//! The dock: a glass shelf of app icons at a screen edge, magnifying under the pointer.
//!
//! Second surface of the Piko process, like Settings: its windows and composition targets are
//! owned by `App` (`App.dock`), driven by the same frame loop (`needs_frame` / `frame`), so it
//! costs nothing while nothing moves. One window per display it shows on (the chosen display,
//! the active window's, or every display); they share the running-app state and draw the same row.
//! A window is sized once to the tallest state (magnified icons, label, bounce) and never resized
//! while animating; `SetWindowRgn` keeps everything outside the dock click-through.
//!
//! Running apps come from the shell hook (`RegisterShellHookWindow`): window created, destroyed,
//! activated, flashing. No polling.
//!
//! Geometry is worked out along two axes so all three edges share one code path: *main* runs
//! along the edge (left → right, or top → bottom), *cross* runs away from it (0 = the screen edge).

pub mod apps;
pub mod flight;
pub mod jumplist;
pub mod taskband;
pub mod geom;
pub mod preview;
pub mod theme;
pub mod uia;

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use crate::edge::Tuck;

use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{ClientToScreen, CreateRectRgn, GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, ScreenToClient, SetWindowRgn, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::RevokeDragDrop;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::anim::{self, Spring};
use crate::app::{path_key, App};
use crate::gfx::Gfx;
use crate::menu::Entry;
use crate::store::{DockCfg, DockItem, DockKind};
use apps::WinApp;

pub const HOTKEY_ID: i32 = 4;
pub const FOCUS_HOTKEY_ID: i32 = 5;
/// Files dropped on the dock (Box<(Vec<String>, x, y)>, screen pixels); +1: a file drag hovers.
pub const WM_DOCK_DROP: u32 = WM_APP + 90;
pub const WM_DOCK_DRAGOVER: u32 = WM_DOCK_DROP + 1;
const T_LAUNCH: usize = 3;
const T_REMOVE: usize = 4;
/// A launch bounce gives up after this long without a window.
const LAUNCH_MS: u32 = 10_000;
/// One bounce: rise, fall, rest (seconds).
pub const BOUNCE_SECS: f32 = 0.7;
/// Drag-off-to-remove: how long the tile must be held away from the shelf.
const REMOVE_HOLD: f32 = 0.3;
const POOF_SECS: f32 = 0.42;
pub const RECYCLE_BIN: &str = "shell:RecycleBinFolder";
/// How big icons are fetched (pixels): the biggest the dock draws them (fully magnified, on its
/// sharpest display), so every size is a scale-down and no memory goes to pixels never shown.
/// Each icon costs its pixels twice (a copy for the GPU), so 256 px icons drawn at 96 cost
/// seven times what they need. Set by `request_icons`.
static ICON_PX: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(128);

pub fn icon_px() -> u32 {
    ICON_PX.load(std::sync::atomic::Ordering::Relaxed)
}

/// The icon size for docks drawn at `scales`: the magnified size (else the tile), in steps of
/// 32 px so a small change of settings doesn't fetch every icon again.
fn icon_px_for(cfg: &DockCfg, scales: impl Iterator<Item = f32>) -> u32 {
    let dip = if cfg.magnify { cfg.max.max(cfg.tile) } else { cfg.tile };
    let scale = scales.fold(1.0f32, f32::max);
    ((dip * scale).ceil() as u32).next_multiple_of(32).clamp(64, 256)
}
const T_LEAVE: usize = 5;
const T_PREVIEW: usize = 6;
const T_MINUTE: usize = 7;
/// "Hide Windows taskbar": check every 10 s that Explorer hasn't shown it again.
const T_TASKBAR: usize = 8;
/// How soon the taskbar is hidden again if Explorer shows it (Start menu, restart).
const TASKBAR_MS: u32 = 2_000;
/// Look at the open windows again shortly after a shell event: Windows announces a closing
/// window while it still exists, and apps that close to the tray hide theirs a moment later.
const T_RESCAN: usize = 9;
/// Polls whether the Alt+Tab switcher is still open (it says nothing when it closes).
const T_SWITCH: usize = 10;
/// Copies the window in front for its close animation (`flight::face`).
const T_FACE: usize = 11;
/// While the pointer is on a dock that magnifies only with a key held: a look at the key.
const T_MAGKEY: usize = 12;
const MAGKEY_MS: u32 = 40;
const FACE_EVERY_MS: u32 = 4000;
/// Hold this long on an open app for its window previews.
const PREVIEW_MS: u32 = 600;

/// Safe Mode: after a crash loop (or Shift held at launch) the dock starts plain: Apple theme, no
/// previews, until Piko next starts normally.
static SAFE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_safe(on: bool) {
    SAFE.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn safe() -> bool {
    SAFE.load(std::sync::atomic::Ordering::Relaxed)
}

/// Three crashes within a minute (crash.log lines start with their time in ms).
pub fn crash_loop(log: &str, now_ms: u64) -> bool {
    log.lines().filter_map(|l| l.split_whitespace().next()?.parse::<u64>().ok()).filter(|&t| t <= now_ms && now_ms - t < 60_000).count() >= 3
}

/// Motion profiles, in the order Settings lists them.
pub const MOTIONS: [&str; 5] = ["Apple", "Snappy", "Playful", "Calm", "Instant"];
/// The current profile and speed (set from the settings in `sync`; every dock spring reads them).
static MOTION: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static SPEED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x3f80_0000); // 1.0

fn set_motion(cfg: &DockCfg) {
    use std::sync::atomic::Ordering::Relaxed;
    MOTION.store(cfg.motion, Relaxed);
    SPEED.store(cfg.motion_speed.to_bits(), Relaxed);
}

/// A dock spring (SwiftUI duration, bounce) re-timed by the motion profile and speed: Snappy is
/// quicker with no overshoot, Playful bouncier, Calm slower and still, Instant lands in a frame
/// or two. Windows' "Animation effects" off still removes every bounce (anim's Reduced profile).
pub fn sp(duration: f32, bounce: f32) -> (f32, f32) {
    use std::sync::atomic::Ordering::Relaxed;
    motion_spring(MOTION.load(Relaxed), f32::from_bits(SPEED.load(Relaxed)), duration, bounce)
}

/// The same re-timing, never overshooting (magnification: icons must not grow past their size).
fn sp_still(duration: f32) -> (f32, f32) {
    use std::sync::atomic::Ordering::Relaxed;
    anim::spring(motion_timing(MOTION.load(Relaxed), f32::from_bits(SPEED.load(Relaxed)), duration, 0.0).0, 0.0)
}

fn motion_spring(profile: u8, speed: f32, duration: f32, bounce: f32) -> (f32, f32) {
    let (d, b) = motion_timing(profile, speed, duration, bounce);
    anim::spring(d, b)
}

fn motion_timing(profile: u8, speed: f32, duration: f32, bounce: f32) -> (f32, f32) {
    let (d, b) = match profile {
        1 => (duration * 0.7, 0.0),
        2 => (duration, if bounce > 0.0 || duration >= 0.25 { (bounce + 0.15).min(0.6) } else { bounce }),
        3 => (duration * 1.3, 0.0),
        4 => (0.02, 0.0),
        _ => (duration, bounce),
    };
    let d = if profile == 4 { d } else { (d / speed.clamp(0.5, 2.0)).clamp(0.02, 2.0) };
    (d, b.clamp(0.0, 0.6))
}
/// Magnification: quick to rise as the pointer arrives, a touch slower to settle when it leaves.
/// Critically damped in every profile (Playful too), so icons never grow past their size; only
/// Hop rises on a bouncy spring, by design. Both scale with the speed setting.
fn grow(cfg: &DockCfg) -> (f32, f32) {
    if cfg.mag_style == 2 {
        sp(0.30 / cfg.mag_speed, 0.35)
    } else if cfg.mag_style == 4 {
        sp_still(ELASTIC_SECS / cfg.mag_speed)
    } else {
        sp_still(0.16 / cfg.mag_speed)
    }
}
fn shrink(cfg: &DockCfg) -> (f32, f32) {
    sp_still(if cfg.mag_style == 4 { ELASTIC_SECS } else { 0.24 } / cfg.mag_speed)
}

/// Muelle's magnification spring, the same both ways: critically damped at ω = 28 rad/s, which is
/// a SwiftUI duration of 2π / 28.
const ELASTIC_SECS: f32 = std::f32::consts::TAU / 28.0;

/// Pointer smoothing time constants (s): off, light, strong.
fn smooth_tau(smoothing: u8) -> f32 {
    match smoothing {
        0 => 0.0,
        1 => 0.02,
        _ => 0.04,
    }
}

/// Pointer along the edge as the wave follows it: raw, or eased for jittery trackpads.
fn point(d: &mut Dock, cfg: &DockCfg, m: f32, c: f32) {
    d.pointer = Some((m, c));
    if cfg.smoothing == 0 || d.intensity.value < 0.01 {
        d.pm.snap(m);
    } else {
        d.pm.target = m; // followed by `ease` each frame
    }
}

/// An exponential filter toward the target: frame-rate independent and, unlike a spring, it
/// never carries speed past a pointer that stops or turns back.
fn ease(s: &mut Spring, tau: f32, dt: f32) {
    if tau <= 0.0 || (s.target - s.value).abs() < 0.05 {
        s.snap(s.target);
    } else {
        s.value += (s.target - s.value) * (1.0 - (-dt / tau).exp());
        s.vel = 0.0;
    }
}

// Shell hook codes (winuser.h).
const HSHELL_WINDOWCREATED: usize = 1;
const HSHELL_WINDOWDESTROYED: usize = 2;
const HSHELL_WINDOWACTIVATED: usize = 4;
const HSHELL_GETMINRECT: usize = 5;
const HSHELL_WINDOWREPLACED: usize = 13;
const HSHELL_RUDEAPPACTIVATED: usize = 0x8004;
const HSHELL_FLASH: usize = 0x8006;

// ---------------- model ----------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SlotKind {
    App,
    File,
    Folder,
    Bin,
    Separator,
    Spacer(f32),
    /// Several apps behind one tile; a click lists them.
    Group,
    /// A minimized window's live thumbnail (`show_minimized`); `windows[0]` is the window.
    Window,
}

/// An app inside a group tile.
#[derive(Clone, Debug)]
pub struct Member {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub windows: Vec<HWND>,
}

/// One thing in the row: a dock item, a running app that isn't pinned, or the separator before those.
#[derive(Clone, Debug)]
pub struct Slot {
    /// Stable key: `i<item id>`, `r<identity>` for running apps, `sep` for the automatic separator.
    pub key: String,
    pub item: Option<u32>,
    pub kind: SlotKind,
    pub name: String,
    /// Shell parsing name its icon comes from ("" = none); a file or folder's path.
    pub icon: String,
    /// Pinned app id, or the running app's identity.
    pub app: Option<String>,
    /// Windows open, front to back.
    pub windows: Vec<HWND>,
    pub minimized: bool,
    pub badge: u32,
    /// Removed: shrinking away, dropped once gone.
    pub leaving: bool,
    /// Group tiles: the apps inside.
    pub members: Vec<Member>,
    /// Live tile: 1 Calendar (today's date), 2 Clock (the time); drawn instead of the icon.
    pub live: u8,
}

impl Slot {
    fn blank(key: String, kind: SlotKind) -> Self {
        Self { key, item: None, kind, name: String::new(), icon: String::new(), app: None, windows: Vec::new(), minimized: false, badge: 0, leaving: false, members: Vec::new(), live: 0 }
    }

    /// Width in tiles, before magnification.
    fn units(&self) -> f32 {
        match self.kind {
            SlotKind::Separator => 0.5,
            SlotKind::Spacer(w) => w,
            _ => 1.0,
        }
    }

    pub fn icon_like(&self) -> bool {
        !matches!(self.kind, SlotKind::Separator | SlotKind::Spacer(_))
    }

    /// Files can be dropped onto it (open with an app, move into a folder, recycle).
    fn takes_files(&self) -> bool {
        matches!(self.kind, SlotKind::App | SlotKind::Folder | SlotKind::Bin)
    }

    /// What a screen reader or the hover label says about it.
    pub fn state(&self) -> String {
        let mut v = Vec::new();
        if !self.windows.is_empty() {
            v.push(if self.minimized { "minimized".to_string() } else { "running".to_string() });
        }
        if self.badge > 0 {
            v.push(format!("{} notification{}", self.badge, if self.badge == 1 { "" } else { "s" }));
        }
        v.join(", ")
    }
}

#[derive(Clone, Copy)]
struct Bounce {
    start: Instant,
    /// Cycles to run (u32::MAX: until stopped; a stop lets the current cycle land).
    cycles: u32,
    /// Lift in tiles.
    height: f32,
    /// Each hop half as high as the one before (1, ½, ¼ …).
    decay: bool,
    /// A glow pulse under the icon instead of a hop.
    glow: bool,
}

impl Bounce {
    /// How high the icon is (0..1 of `height`, before scaling by it), or how bright the glow is.
    fn level(&self) -> f32 {
        if self.done() {
            return 0.0;
        }
        let t = self.start.elapsed().as_secs_f32();
        let k = if self.decay { 0.5f32.powi((t / BOUNCE_SECS) as i32).max(0.125) } else { 1.0 };
        bounce_lift(t) * k
    }

    fn lift(&self) -> f32 {
        if self.glow { 0.0 } else { self.level() * self.height }
    }

    /// Launch bounce from the settings (None: off, or Instant motion).
    fn launch(cfg: &DockCfg) -> Option<Self> {
        (cfg.bounce_launch && cfg.motion != 4).then(|| Self {
            start: Instant::now(),
            cycles: if cfg.bounce_count == 0 { u32::MAX } else { cfg.bounce_count as u32 },
            height: cfg.bounce_height,
            decay: cfg.bounce_style == 1,
            glow: cfg.bounce_style == 2,
        })
    }

    /// Attention bounce (an app flashing its taskbar button): three hops, a little higher.
    fn attention(cfg: &DockCfg) -> Option<Self> {
        (cfg.bounce_attention && cfg.motion != 4).then(|| Self { start: Instant::now(), cycles: 3, height: (cfg.bounce_height * 1.45).min(1.2), decay: false, glow: cfg.bounce_style == 2 })
    }

    fn done(&self) -> bool {
        self.start.elapsed().as_secs_f32() >= self.cycles as f32 * BOUNCE_SECS
    }

    fn stop(&mut self) {
        let t = self.start.elapsed().as_secs_f32();
        self.cycles = self.cycles.min(((t / BOUNCE_SECS).ceil() as u32).max(1));
    }
}

/// Height (0..1) of a bounce `t` seconds in: rise decelerating like a thrown object (ease-out
/// quad), fall accelerating (ease-in quad), then a 60 ms rest on the shelf.
/// Muelle's hop: one sine arch per `BOUNCE_SECS`, landing and taking off again in one beat.
pub fn bounce_lift(t: f32) -> f32 {
    (std::f32::consts::PI * t / BOUNCE_SECS).sin().abs()
}

/// Per-slot motion.
struct Fx {
    /// 0 → 1 when added, → 0 when removed.
    appear: Spring,
    press: Spring,
    /// Running dot: 0 → 1.
    dot: Spring,
    /// Offset along main / cross (DIPs): reorders slide, a dropped tile settles into its slot.
    shift: Spring,
    rise: Spring,
    bounce: Option<Bounce>,
    /// Removed by dragging off (it went up in a poof): only its gap closes.
    gone: bool,
}

impl Fx {
    fn new(appear: f32) -> Self {
        Self { appear: Spring::new(appear, 0.002), press: Spring::new(0.0, 0.01), dot: Spring::new(0.0, 0.01), shift: Spring::new(0.0, 0.1), rise: Spring::new(0.0, 0.1), bounce: None, gone: false }
    }

    fn springs(&mut self) -> [&mut Spring; 5] {
        [&mut self.appear, &mut self.press, &mut self.dot, &mut self.shift, &mut self.rise]
    }

    fn settled(&self) -> bool {
        [&self.appear, &self.press, &self.dot, &self.shift, &self.rise].iter().all(|s| s.settled()) && self.bounce.is_none()
    }
}

/// A tile being dragged inside the dock.
struct Drag {
    key: String,
    item: Option<u32>,
    start: (f32, f32),
    at: (f32, f32),
    /// Pointer offset from the tile's centre when it was picked up.
    grab: (f32, f32),
    active: bool,
    remove_since: Option<Instant>,
}

/// The little cloud a tile dragged off the dock vanishes in.
pub struct Poof {
    pub start: Instant,
    /// Window coordinates (DIPs) and the tile size.
    pub x: f32,
    pub y: f32,
    pub size: f32,
}

/// The dragged tile, drawn at the pointer: slot index, centre (main, cross), about to be removed.
#[derive(Clone, Copy)]
pub struct Ghost {
    pub i: usize,
    pub m: f32,
    pub c: f32,
    pub remove: bool,
}

/// Where everything is this frame (axis coordinates, DIPs). Hit-testing reads the same numbers.
#[derive(Clone, Default)]
pub struct Lay {
    pub t: f32,
    /// A resting icon's size (DIPs; at most `t`).
    pub icon: f32,
    /// Slide offset along cross (negative = hidden past the edge).
    pub off: f32,
    /// Shelf: main start and length; along cross it starts at `gap + off`, `shelf_h` deep.
    pub shelf_m: f32,
    pub shelf_w: f32,
    pub shelf_h: f32,
    pub gap: f32,
    /// Shelf padding across the edge, in tiles (theme token; the dots sit in it).
    pub pad: f32,
    pub x: Vec<f32>,
    pub w: Vec<f32>,
    pub s: Vec<f32>,
    pub lift: Vec<f32>,
    /// Glow-pulse bounces (0..1 per slot).
    pub glow: Vec<f32>,
    pub ghost: Option<Ghost>,
}

impl Lay {
    /// Where the icon cells start (cross): above the shelf's bottom padding, which holds the dots.
    pub fn icon_base(&self) -> f32 {
        self.gap + self.off + self.t * self.pad
    }

    fn centre(&self, i: usize) -> f32 {
        self.x[i] + self.w[i] / 2.0
    }
}

/// One dock window (one per display it shows on).
pub struct Dock {
    pub hwnd: HWND,
    pub gfx: Gfx,
    pub mon: HMONITOR,
    pub scale: f32,
    /// Window size (DIPs).
    pub w: f32,
    pub h: f32,
    pub edge: u8,
    pub dirty: bool,
    pub slots: Vec<Slot>,
    fx: HashMap<String, Fx>,
    /// Pointer (main, cross); kept after it leaves so the wave collapses in place.
    pointer: Option<(f32, f32)>,
    tracking: bool,
    pub intensity: Spring,
    pub reveal: Spring,
    /// Smoothed pointer along the edge (`point`).
    pm: Spring,
    pub label: Spring,
    pub hot: Option<String>,
    press: Option<String>,
    drag: Option<Drag>,
    /// A file drag from another app is over the dock.
    drop_at: Option<(f32, f32)>,
    /// Drop feedback: the tile it would land on, or the main position of the insertion gap.
    pub drop_target: Option<usize>,
    pub drop_marker: Option<f32>,
    tuck: Tuck,
    /// An app in full screen is in front on this display (`DockCfg::hide_fullscreen`).
    full: bool,
    /// The app in front is maximized on this display, or reaches over the shelf (`DockCfg::dodge`).
    covered: bool,
    /// Called up with the shortcut where it hides: out until the pointer has been on it.
    pinned: bool,
    /// Its window is on screen (if only as a strip at the edge): not while hidden over full screen.
    shown: bool,
    region: (i32, i32, i32, i32),
    pub lay: Lay,
    pub poofs: Vec<Poof>,
    /// Slot positions before the last rebuild (reorders slide from there).
    flip: Option<HashMap<String, f32>>,
    /// A dropped tile settles from here (key, main, cross) into its slot.
    settle: Option<(String, f32, f32)>,
    /// Changing edge: sliding out of the old one; `frame` moves the window and slides it back in.
    moving: bool,
    last: Instant,
    /// Minimized-window tiles' DWM thumbnails, by window.
    thumbs: HashMap<isize, isize>,
}

/// Deferred work that runs its own message loop (menus), done after the App borrow ends.
enum Job {
    Menu { win: usize, key: String, at: Option<POINT> },
    Stack { win: usize, key: String, at: POINT },
    Group { win: usize, key: String, at: POINT },
    /// "Add apps": every installed app, a page of names at a time (`page` None: the pages, and
    /// a search field with `query` typed in it).
    Apps { at: usize, page: Option<usize>, query: String },
}

/// The icons of apps `ids` (Start's), for a menu: those not loaded yet are asked for, and waited
/// for a moment (the menu can't add them once open).
fn app_icons(ids: &[String]) -> Vec<Option<crate::gfx::Image>> {
    let keys = ask_icons(ids);
    let t = Instant::now();
    loop {
        let have = crate::with_app_pub(|a| keys.iter().filter(|(k, _)| a.thumbs.contains_key(k)).count()).unwrap_or(0);
        if have == keys.len() || t.elapsed() > std::time::Duration::from_millis(400) {
            break;
        }
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    crate::with_app_pub(|a| keys.iter().map(|(k, _)| a.thumbs.get(k).map(|i| crate::gfx::Image::new(i.w, i.h, i.px.clone()))).collect()).unwrap_or_else(|| keys.iter().map(|_| None).collect())
}

/// Asks for the icons of apps `ids` not loaded or asked for yet; their keys and paths.
fn ask_icons(ids: &[String]) -> Vec<(u64, String)> {
    let keys: Vec<(u64, String)> = ids.iter().map(|id| crate::launcher::shell_path(id)).map(|p| (icon_key(&p), p)).collect();
    crate::with_app_pub(|a| {
        let want: Vec<(u64, String)> = keys.iter().filter(|(k, _)| !a.thumbs.contains_key(k) && !a.icon_req.contains(k)).cloned().collect();
        a.icon_req.extend(want.iter().map(|w| w.0));
        if !want.is_empty() {
            crate::sys::spawn_icons(want, icon_px() as i32);
        }
    });
    keys
}

/// The icons of apps `ids` loaded so far, without waiting (the rest are asked for).
fn app_icons_now(ids: &[String]) -> Vec<Option<crate::gfx::Image>> {
    let keys = ask_icons(ids);
    crate::with_app_pub(|a| keys.iter().map(|(k, _)| a.thumbs.get(k).map(|i| crate::gfx::Image::new(i.w, i.h, i.px.clone()))).collect()).unwrap_or_else(|| keys.iter().map(|_| None).collect())
}

/// App `id` comes off the dock if it is on it, else goes on at `at`.
fn toggle_app(at: usize, id: &str) {
    crate::with_app_pub(|a| {
        let c = &mut a.store.dock;
        match c.items.iter().position(|i| matches!(&i.kind, DockKind::App { app } if app.eq_ignore_ascii_case(id))) {
            Some(p) => {
                c.items.remove(p);
            }
            None => {
                c.add(at.min(c.items.len()), DockKind::App { app: id.to_string() });
            }
        }
        a.store.save();
        rebuild(a);
    });
}

/// App `id` is on the dock.
fn docked(id: &str) -> bool {
    crate::with_app_pub(|a| a.store.dock.items.iter().any(|i| matches!(&i.kind, DockKind::App { app } if app.eq_ignore_ascii_case(id)))).unwrap_or(false)
}

/// Search results the Add apps menu lists at most (more than fit; it cuts them).
const APPS_FOUND: usize = 40;

/// Most apps one menu page lists (fits a 720 px screen).
const APPS_PAGE: usize = 18;

/// Every installed app (Start's list), split into alphabetical pages of at most `APPS_PAGE`,
/// whole letters kept together where they fit; each page with its label ("A – C", "Sa – St").
fn app_pages(apps: &[crate::launcher::AppEntry]) -> Vec<(String, std::ops::Range<usize>)> {
    let first = |i: usize| apps[i].name.chars().next().map(|c| c.to_ascii_uppercase()).unwrap_or('#');
    let mut pages: Vec<std::ops::Range<usize>> = Vec::new();
    let mut start = 0;
    while start < apps.len() {
        // Grow by whole letters while the page has room; a letter alone too big is cut.
        let mut end = start;
        while end < apps.len() {
            let mut next = end;
            while next < apps.len() && first(next) == first(end) {
                next += 1;
            }
            if next - start <= APPS_PAGE {
                end = next;
            } else {
                if end == start {
                    end = start + APPS_PAGE;
                }
                break;
            }
        }
        pages.push(start..end);
        start = end;
    }
    // A label end is as much of the name as tells it from its neighbour on the next page over
    // (one letter, unless a letter is split across pages), capitalized.
    let lower = |i: usize| apps[i].name.to_lowercase().chars().collect::<Vec<char>>();
    let need = |i: usize, j: usize| lower(i).iter().zip(lower(j)).take_while(|(x, y)| **x == *y).count() + 1;
    let lead = |i: usize, n: usize| {
        let s: String = apps[i].name.chars().take(n.min(12)).collect();
        let mut c = s.trim_end().chars();
        c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
    };
    pages
        .into_iter()
        .map(|r| {
            let (a, b) = (r.start, r.end - 1);
            let mut start = if a > 0 { need(a, a - 1) } else { 1 };
            let mut end = if b + 1 < apps.len() { need(b, b + 1) } else { 1 };
            if first(a) == first(b) {
                // One letter: both ends as long, enough to tell them apart too.
                let n = start.max(end).max(need(a, b));
                (start, end) = (n, n);
            }
            let label = if a == b { lead(a, 12) } else { format!("{} – {}", lead(a, start), lead(b, end)) };
            (label, r)
        })
        .collect()
}

/// Every dock window and what they share.
pub struct Docks {
    pub wins: Vec<Dock>,
    running: Vec<WinApp>,
    ids: HashMap<isize, (u32, WinApp)>,
    /// Running unpinned apps in the order they were first seen (like the taskbar).
    order: Vec<String>,
    expanded: HashMap<String, String>,
    pub attention: HashSet<String>,
    bin_full: Option<bool>,
    /// Hidden with the shortcut.
    user_hidden: bool,
    /// Keyboard focus (Ctrl+Alt+Shift+D): window index and the focused slot.
    pub focus: Option<(usize, String)>,
    shellhook: u32,
    job: Option<Job>,
    /// The theme's design tokens (`theme::resolve(cfg.theme)`).
    pub tk: theme::Tokens,
    /// Window previews, while shown.
    pub preview: Option<preview::Preview>,
    /// The jump list in the open app menu (`M_JUMP` + index).
    jump: Vec<jumplist::Task>,
    /// Genie flights in the air (one at a time; see `flight`).
    flights: Vec<flight::Flight>,
    /// Windows' close animations Piko plays for calmed windows (`flight::closed`).
    closings: Vec<flight::Closing>,
    /// Alt+Tab is open: a hidden dock is up to show the open apps until it closes.
    switching: bool,
    /// The selection Alt+Tab is on, worked out from the keys (see `Follow`).
    follow: Option<Follow>,
    /// The last app window in front that wasn't the switcher.
    last_front: HWND,
}

impl Dock {
    pub fn main_len(&self) -> f32 {
        if self.edge == 0 { self.w } else { self.h }
    }

    pub fn cross_len(&self) -> f32 {
        if self.edge == 0 { self.h } else { self.w }
    }

    /// Axis rect → window rect [x, y, w, h] (DIPs).
    pub fn rect(&self, m: f32, c: f32, mw: f32, cw: f32) -> [f32; 4] {
        match self.edge {
            1 => [c, m, cw, mw],
            2 => [self.w - c - cw, m, cw, mw],
            _ => [m, self.h - c - cw, mw, cw],
        }
    }

    /// Window point → (main, cross).
    fn to_axis(&self, x: f32, y: f32) -> (f32, f32) {
        match self.edge {
            1 => (y, x),
            2 => (y, self.w - x),
            _ => (x, self.h - y),
        }
    }

    fn mouse(&self, lp: LPARAM) -> (f32, f32) {
        let (x, y) = ((lp.0 & 0xffff) as i16 as f32 / self.scale, ((lp.0 >> 16) & 0xffff) as i16 as f32 / self.scale);
        self.to_axis(x, y)
    }

    fn screen_to_axis(&self, x: i32, y: i32) -> (f32, f32) {
        let mut p = POINT { x, y };
        unsafe {
            let _ = ScreenToClient(self.hwnd, &mut p);
        }
        self.to_axis(p.x as f32 / self.scale, p.y as f32 / self.scale)
    }

    /// Screen pixels of an axis point.
    fn to_screen(&self, m: f32, c: f32) -> POINT {
        let r = self.rect(m, c, 0.0, 0.0);
        let mut p = POINT { x: (r[0] * self.scale) as i32, y: (r[1] * self.scale) as i32 };
        unsafe {
            let _ = ClientToScreen(self.hwnd, &mut p);
        }
        p
    }

    /// Screen pixels of the shelf where it rests (shown, unmagnified), from the screen edge out.
    pub fn shelf_screen(&self) -> RECT {
        let l = &self.lay;
        let a = self.to_screen(l.shelf_m, 0.0);
        let b = self.to_screen(l.shelf_m + l.shelf_w, l.gap + l.off.max(0.0) + l.shelf_h);
        RECT { left: a.x.min(b.x), top: a.y.min(b.y), right: a.x.max(b.x), bottom: a.y.max(b.y) }
    }

    /// Screen rect [x, y, w, h] (pixels) of slot `i`'s icon, for menus and screen readers.
    pub fn slot_screen(&self, i: usize) -> [f32; 4] {
        self.slot_screen_in(&self.lay, i)
    }

    /// `slot_screen` in layout `l`.
    fn slot_screen_in(&self, l: &Lay, i: usize) -> [f32; 4] {
        if i >= l.x.len() {
            return [0.0; 4];
        }
        let size = l.t * l.s[i];
        let r = self.rect(l.x[i], l.icon_base() + l.lift[i], l.w[i], size);
        let p = self.to_screen(0.0, 0.0);
        let o = self.rect(0.0, 0.0, 0.0, 0.0);
        let (ox, oy) = (p.x as f32 - o[0] * self.scale, p.y as f32 - o[1] * self.scale);
        [ox + r[0] * self.scale, oy + r[1] * self.scale, r[2] * self.scale, r[3] * self.scale]
    }

    pub fn fx_appear(&self, key: &str) -> f32 {
        self.fx.get(key).map_or(1.0, |f| f.appear.value.clamp(0.0, 1.0))
    }

    pub fn fx_press(&self, key: &str) -> f32 {
        self.fx.get(key).map_or(0.0, |f| f.press.value.clamp(0.0, 1.0))
    }

    pub fn fx_dot(&self, key: &str) -> f32 {
        self.fx.get(key).map_or(0.0, |f| f.dot.value.clamp(0.0, 1.5))
    }

    pub fn fx_gone(&self, key: &str) -> bool {
        self.fx.get(key).is_some_and(|f| f.gone)
    }

    fn hidden(&self) -> bool {
        self.reveal.target < 0.5
    }

    fn needs_frame(&self) -> bool {
        // An app's busy bar sweeps while the dock shows.
        let busy = self.reveal.value > 0.02 && taskband::animating() && self.slots.iter().any(|s| taskband::progress_of(&s.windows).is_some_and(|p| p.state == taskband::State::Indeterminate));
        busy || self.dirty || !self.intensity.settled() || !self.pm.settled() || !self.reveal.settled() || !self.label.settled() || self.fx.values().any(|f| !f.settled()) || !self.poofs.is_empty()
    }
}

impl Docks {
    fn new() -> Self {
        Self { wins: Vec::new(), running: Vec::new(), ids: HashMap::new(), order: Vec::new(), expanded: HashMap::new(), attention: HashSet::new(), bin_full: None, user_hidden: false, focus: None, shellhook: unsafe { RegisterWindowMessageW(windows::core::w!("SHELLHOOK")) }, job: None, tk: theme::APPLE, preview: None, jump: Vec::new(), flights: Vec::new(), closings: Vec::new(), switching: false, follow: None, last_front: HWND::default() }
    }

    fn win_of(&self, hwnd: HWND) -> Option<usize> {
        self.wins.iter().position(|d| d.hwnd == hwnd)
    }

    /// Every display's slots: with "each display's own windows" they differ, so nothing about an
    /// app may be looked up in one dock's row alone.
    fn slots(&self) -> impl Iterator<Item = &Slot> {
        self.wins.iter().flat_map(|d| d.slots.iter())
    }

    /// The key of the tile that holds window `h`, on whichever display.
    fn key_of(&self, h: HWND) -> Option<String> {
        self.slots().find(|s| s.windows.contains(&h)).map(|s| s.key.clone())
    }
}

/// Icon cache key for a shell path (whatever its size: a new size replaces the old one in place).
pub fn icon_key(path: &str) -> u64 {
    path_key(&format!("dock|{path}"))
}

/// Every icon key the dock may draw (kept when the shared thumbnail cache is pruned).
pub fn icon_keys(a: &App) -> Vec<u64> {
    let Some(ds) = &a.dock else { return Vec::new() };
    ds.slots().flat_map(|s| std::iter::once(s.icon.as_str()).chain(s.members.iter().map(|m| m.icon.as_str()))).filter(|p| !p.is_empty()).map(icon_key).collect()
}

/// Something the dock draws changed (a thumbnail arrived).
pub fn touch(a: &mut App) {
    if let Some(ds) = &mut a.dock {
        for d in &mut ds.wins {
            d.dirty = true;
        }
    }
}

// ---------------- lifecycle ----------------

fn destroy(d: Dock) {
    crate::edge::watch(d.hwnd, None);
    unsafe {
        for t in d.thumbs.values() {
            let _ = windows::Win32::Graphics::Dwm::DwmUnregisterThumbnail(*t);
        }
        let _ = UnregisterHotKey(Some(d.hwnd), HOTKEY_ID);
        let _ = UnregisterHotKey(Some(d.hwnd), FOCUS_HOTKEY_ID);
        let _ = DeregisterShellHookWindow(d.hwnd);
        let _ = RevokeDragDrop(d.hwnd);
        let _ = DestroyWindow(d.hwnd);
    }
}

/// The displays the dock should be on.
fn targets(a: &App) -> Vec<HMONITOR> {
    let mons = crate::sys::monitors();
    let cfg = &a.store.dock;
    match cfg.mode {
        2 if !mons.is_empty() => mons,
        1 => vec![follow_monitor(a).unwrap_or_else(|| a.dock.as_ref().and_then(|ds| ds.wins.first()).map_or_else(primary, |d| d.mon))],
        _ => vec![mons.get(cfg.display as usize).or(mons.first()).copied().unwrap_or_else(primary)],
    }
}

fn primary() -> HMONITOR {
    unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) }
}

/// The display of the window in front, unless that's one of Piko's own.
fn follow_monitor(a: &App) -> Option<HMONITOR> {
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_invalid() || fg == a.hwnd || a.dock.as_ref().is_some_and(|ds| ds.win_of(fg).is_some()) || a.settings_win.as_ref().is_some_and(|s| s.hwnd == fg) {
        return None;
    }
    Some(unsafe { MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) })
}

/// Create, update or remove the dock windows to match the settings and the displays.
pub fn sync(a: &mut App) {
    if !a.store.dock.on {
        if a.store.dock.taskbar_saved.is_some() {
            taskbar::toggle(&mut a.store.dock); // the taskbar comes back with the dock gone
            a.store.save();
        }
        if let Some(mut ds) = a.dock.take() {
            if let Some(p) = ds.preview.take() {
                preview::close(p);
            }
            ds.wins.into_iter().for_each(destroy);
        }
        // Windows get their own animations back, and nothing is watched any more.
        flight::release_all();
        dodge_hooks(false, HWND::default());
        start_hook(false);
        return;
    }
    if a.store.dock.items.is_empty() && !a.store.dock.seeded {
        seed(&mut a.store.dock);
        a.store.save();
    }
    if !a.store.dock.essentials {
        add_essentials(&mut a.store.dock, in_apps_folder);
        a.store.save();
    }
    apps_listed(a);
    let dl = if a.store.dock.show_downloads && a.store.dock.downloads_item.is_none() { downloads_dir() } else { None };
    if reconcile_downloads(&mut a.store.dock, dl) {
        a.store.save();
    }
    if a.store.dock.taskbar_saved.is_none() {
        taskbar::toggle(&mut a.store.dock); // one at a time: the dock is on, so the taskbar goes
        a.store.save();
    }
    let mons = targets(a);
    if a.dock.is_none() {
        a.dock = Some(Docks::new());
        if a.apps.is_empty() {
            crate::launcher::scan(); // names for pinned apps (WM_APP_APPS rebuilds)
        }
    }
    let cfg = a.store.dock.clone();
    let anim_ok = a.anim_ok;
    let Some(ds) = a.dock.as_mut() else { return };
    if let Some(p) = ds.preview.take() {
        preview::close(p);
    }
    ds.tk = if safe() { theme::APPLE } else { theme::resolve(&cfg.theme) };
    if ds.tk.wallpaper {
        theme::refresh_wallpaper();
    }
    let tk = ds.tk;
    set_motion(&cfg);
    let mut keep: Vec<Dock> = Vec::new();
    for d in ds.wins.drain(..) {
        if mons.contains(&d.mon) && !keep.iter().any(|k| k.mon == d.mon) {
            keep.push(d);
        } else {
            destroy(d);
        }
    }
    for m in &mons {
        if !keep.iter().any(|k| k.mon == *m) {
            if let Some(mut d) = create() {
                d.mon = *m;
                keep.push(d);
            }
        }
    }
    keep.sort_by_key(|d| mons.iter().position(|m| *m == d.mon));
    ds.wins = keep;
    ds.focus = ds.focus.take().filter(|f| f.0 < ds.wins.len());
    // The shell hook and the shortcuts live on the first window only (one event each).
    for (i, d) in ds.wins.iter().enumerate() {
        unsafe {
            let _ = UnregisterHotKey(Some(d.hwnd), HOTKEY_ID);
            let _ = UnregisterHotKey(Some(d.hwnd), FOCUS_HOTKEY_ID);
            if i == 0 {
                let _ = RegisterShellHookWindow(d.hwnd);
                if cfg.hotkey {
                    let _ = RegisterHotKey(Some(d.hwnd), HOTKEY_ID, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, b'D' as u32);
                    let _ = RegisterHotKey(Some(d.hwnd), FOCUS_HOTKEY_ID, MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, b'D' as u32);
                }
            } else {
                let _ = DeregisterShellHookWindow(d.hwnd);
            }
        }
    }
    taskbar::hold(&cfg);
    if let Some(d) = ds.wins.first() {
        unsafe {
            if cfg.taskbar_saved.is_some() {
                SetTimer(Some(d.hwnd), T_TASKBAR, TASKBAR_MS, None);
            } else {
                let _ = KillTimer(Some(d.hwnd), T_TASKBAR);
            }
        }
    }
    let user_hidden = ds.user_hidden;
    for d in &mut ds.wins {
        let show = !auto_hides(&cfg, user_hidden, d) || d.tuck.peek;
        if d.edge != cfg.edge && anim_ok && cfg.slide > 0.0 && d.reveal.value > 0.05 {
            d.moving = true;
            reveal(d, false, cfg.slide);
            continue;
        }
        if d.moving {
            continue; // still sliding out: `frame` places it with the newest settings
        }
        place(d, &cfg, &tk);
        if show != (d.reveal.target > 0.5) || (show && d.reveal.value < 0.01) {
            reveal(d, show, cfg.slide);
        }
    }
    unsafe { SetTimer(Some(a.hwnd), crate::app::T_COVER, crate::app::COVER_MS, None) };
    refresh(a);
    dodge(a);
}

fn create() -> Option<Dock> {
    unsafe {
        let inst = GetModuleHandleW(None).ok()?;
        let class = w!("PikoDock");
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
        let hwnd = CreateWindowExW(ex, class, &HSTRING::from(format!("{} Dock", crate::APP_NAME)), WS_POPUP, 0, 0, 1, 1, None, None, Some(inst.into()), None).ok()?;
        let Ok(gfx) = Gfx::new(hwnd, 1, 1) else {
            let _ = DestroyWindow(hwnd);
            return None;
        };
        crate::sys::register_drop_to(hwnd, WM_DOCK_DROP);
        let d = Dock {
            hwnd,
            gfx,
            mon: primary(),
            scale: 1.0,
            w: 1.0,
            h: 1.0,
            edge: 0,
            dirty: true,
            slots: Vec::new(),
            fx: HashMap::new(),
            pointer: None,
            tracking: false,
            intensity: Spring::new(0.0, 0.001),
            reveal: Spring::new(0.0, 0.002),
            pm: Spring::new(0.0, 0.05),
            label: Spring::new(0.0, 0.01),
            hot: None,
            press: None,
            drag: None,
            drop_at: None,
            drop_target: None,
            drop_marker: None,
            tuck: Tuck::default(),
            full: false,
            covered: false,
            pinned: false,
            shown: true,
            region: (0, 0, 0, 0),
            lay: Lay::default(),
            poofs: Vec::new(),
            flip: None,
            settle: None,
            moving: false,
            last: Instant::now(),
            thumbs: HashMap::new(),
        };
        if !cfg!(test) {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE); // tests drive it hidden
        }
        Some(d)
    }
}

/// First run: the apps pinned to the taskbar (else a few Windows basics), then the Recycle Bin.
fn seed(cfg: &mut DockCfg) {
    cfg.seeded = true;
    // Brave is the browser: other browsers pinned to the taskbar stay off the dock.
    let mut ids: Vec<String> = taskbar_pins().into_iter().filter(|id| !other_browser(id)).collect();
    if ids.len() < 3 {
        for id in ["Microsoft.Windows.Explorer", "windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel", "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App", "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"] {
            if !ids.iter().any(|i| i.eq_ignore_ascii_case(id)) && in_apps_folder(id) {
                ids.push(id.to_string());
            }
        }
    }
    for id in ids {
        let at = cfg.items.len();
        cfg.add(at, DockKind::App { app: id });
    }
    let at = cfg.items.len();
    cfg.add(at, DockKind::Separator);
    cfg.add(at + 1, DockKind::RecycleBin);
    add_essentials(cfg, in_apps_folder);
}

/// Start's list of apps is in: the Mac dock's apps are added, once. Only apps it lists count as
/// installed (an app's id can resolve in the Apps folder while Start hides it).
pub fn apps_listed(a: &mut App) {
    if a.store.dock.on && !a.store.dock.mac_apps && !a.apps.is_empty() {
        let listed: HashSet<String> = a.apps.iter().map(|e| e.id.to_lowercase()).collect();
        add_mac_apps(&mut a.store.dock, |id| listed.contains(&id.to_lowercase()));
        a.store.save();
        rebuild(a);
    }
}

/// Edge, Chrome, Firefox, Opera, Vivaldi: browsers other than Brave.
fn other_browser(id: &str) -> bool {
    let id = id.to_lowercase();
    ["msedge", "chrome", "firefox", "opera", "vivaldi"].iter().any(|b| id.contains(b))
}

/// The Mac dock's apps, as Windows has them, each the first of its candidates installed: Brave
/// (Safari) after File Explorer; Mail, Calendar, Photos, Messages, Notes, Reminders and Music
/// before Settings. Once; anything already on the dock stays where it is.
fn add_mac_apps(cfg: &mut DockCfg, installed: impl Fn(&str) -> bool) {
    cfg.mac_apps = true;
    let has = |cfg: &DockCfg, id: &str| cfg.items.iter().any(|i| matches!(&i.kind, DockKind::App { app } if apps::match_key(app) == apps::match_key(id)));
    if !has(cfg, "Brave") && installed("Brave") {
        let at = cfg.items.iter().position(|i| matches!(&i.kind, DockKind::App { app } if app == EXPLORER || app == START)).map_or(0, |p| p + 1);
        let at = cfg.items.iter().position(|i| matches!(&i.kind, DockKind::App { app } if app == EXPLORER)).map_or(at, |p| p + 1);
        cfg.add(at, DockKind::App { app: "Brave".into() });
    }
    const MAC: &[&[&str]] = &[
        // Mail
        &["Microsoft.OutlookForWindows_8wekyb3d8bbwe!Microsoft.OutlookforWindows", "Microsoft.Office.OUTLOOK.EXE.15"],
        // Calendar
        &["Microsoft.M365Companions_8wekyb3d8bbwe!Calendar"],
        // Photos
        &["Microsoft.Windows.Photos_8wekyb3d8bbwe!App", "Microsoft.OneDrive.Photos_8wekyb3d8bbwe!OneDrive.App"],
        // Messages
        &["Microsoft.YourPhone_8wekyb3d8bbwe!App"],
        // Notes
        &["Microsoft.MicrosoftStickyNotes_8wekyb3d8bbwe!App", "Microsoft.Office.OneNote.MemoryPreview", "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"],
        // Reminders
        &["Microsoft.Todos_8wekyb3d8bbwe!App"],
        // Music
        &["Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic"],
    ];
    for kind in MAC {
        if kind.iter().any(|id| has(cfg, id)) {
            continue;
        }
        let Some(id) = kind.iter().find(|id| installed(id)) else { continue };
        let at = cfg
            .items
            .iter()
            .position(|i| matches!(&i.kind, DockKind::App { app } if app == SETTINGS_APP || app == STORE_APP))
            .or_else(|| cfg.items.iter().rposition(|i| matches!(i.kind, DockKind::App { .. } | DockKind::Group { .. })).map(|p| p + 1))
            .unwrap_or(0);
        cfg.add(at, DockKind::App { app: id.to_string() });
    }
}

/// File Explorer, Settings and the Microsoft Store: the Finder, System Settings and App Store of
/// the Mac's dock.
const EXPLORER: &str = "Microsoft.Windows.Explorer";
const SETTINGS_APP: &str = "windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel";
const STORE_APP: &str = "Microsoft.WindowsStore_8wekyb3d8bbwe!App";

/// The Mac dock's standing items, once, around what is there: the Start button (Launchpad) and
/// File Explorer (Finder) first, Settings and the Store after the apps, then Downloads and the
/// Recycle Bin (Trash) at the end. Anything already on the dock stays where it is.
fn add_essentials(cfg: &mut DockCfg, installed: impl Fn(&str) -> bool) {
    cfg.essentials = true;
    let has = |cfg: &DockCfg, id: &str| cfg.items.iter().any(|i| matches!(&i.kind, DockKind::App { app } if app.eq_ignore_ascii_case(id)));
    if !has(cfg, START) {
        cfg.add(0, DockKind::App { app: START.into() });
    }
    if !has(cfg, EXPLORER) && installed(EXPLORER) {
        let at = cfg.items.iter().position(|i| matches!(&i.kind, DockKind::App { app } if app == START)).map_or(0, |p| p + 1);
        cfg.add(at, DockKind::App { app: EXPLORER.into() });
    }
    for id in [SETTINGS_APP, STORE_APP] {
        if !has(cfg, id) && installed(id) {
            let at = cfg.items.iter().rposition(|i| matches!(i.kind, DockKind::App { .. } | DockKind::Group { .. })).map_or(0, |p| p + 1);
            cfg.add(at, DockKind::App { app: id.into() });
        }
    }
    cfg.show_downloads = true;
    if !cfg.items.iter().any(|i| i.kind == DockKind::RecycleBin) {
        if !cfg.items.last().is_some_and(|i| i.kind == DockKind::Separator) {
            let at = cfg.items.len();
            cfg.add(at, DockKind::Separator);
        }
        let at = cfg.items.len();
        cfg.add(at, DockKind::RecycleBin);
    }
}

fn in_apps_folder(id: &str) -> bool {
    use windows::Win32::UI::Shell::{IShellItem, SHCreateItemFromParsingName};
    unsafe { SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(crate::launcher::shell_path(id)), None).is_ok() }
}

/// Apps pinned to the taskbar: the shortcuts in `User Pinned\TaskBar` (desktop apps), each as its
/// AUMID if the shortcut carries one, else its target program.
fn taskbar_pins() -> Vec<String> {
    let Some(base) = std::env::var_os("APPDATA") else { return Vec::new() };
    let dir = std::path::PathBuf::from(base).join("Microsoft\\Internet Explorer\\Quick Launch\\User Pinned\\TaskBar");
    let Ok(rd) = std::fs::read_dir(&dir) else { return Vec::new() };
    let mut links: Vec<_> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk"))).collect();
    links.sort();
    let mut out: Vec<String> = Vec::new();
    for l in links {
        let Some(ls) = l.to_str() else { continue };
        if let Some(id) = apps::link_app(ls) {
            if !id.to_lowercase().ends_with("\\explorer.exe") && !out.contains(&id) {
                out.push(id);
            }
        }
    }
    out
}

/// A display's device name (`\\.\DISPLAY2`): what per-display settings are kept by.
pub fn display_id(mon: HMONITOR) -> String {
    let mut mi = windows::Win32::Graphics::Gdi::MONITORINFOEXW { monitorInfo: MONITORINFO { cbSize: std::mem::size_of::<windows::Win32::Graphics::Gdi::MONITORINFOEXW>() as u32, ..Default::default() }, ..Default::default() };
    if !unsafe { GetMonitorInfoW(mon, &mut mi as *mut _ as *mut MONITORINFO) }.as_bool() {
        return String::new();
    }
    let n = mi.szDevice.iter().position(|c| *c == 0).unwrap_or(mi.szDevice.len());
    String::from_utf16_lossy(&mi.szDevice[..n])
}

/// The dock's size on display `id` as a factor of the set size (50 %–150 %).
pub fn display_size(cfg: &DockCfg, id: &str) -> f32 {
    cfg.display_sizes.iter().find(|(d, _)| d == id).map_or(1.0, |(_, p)| (*p).clamp(50, 150) as f32 / 100.0)
}

fn place(d: &mut Dock, cfg: &DockCfg, tk: &theme::Tokens) {
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        if !GetMonitorInfoW(d.mon, &mut mi).as_bool() {
            d.mon = primary();
            let _ = GetMonitorInfoW(d.mon, &mut mi);
        }
    }
    // A bigger or smaller dock on this display: everything in it scales together.
    let scale = crate::app::monitor_scale(d.mon) * display_size(cfg, &display_id(d.mon));
    let wa = mi.rcWork;
    let cpx = (window_cross(cfg, tk) * scale).ceil() as i32;
    let (x, y, w, h) = match cfg.edge {
        1 => (wa.left, wa.top, cpx, wa.bottom - wa.top),
        2 => (wa.right - cpx, wa.top, cpx, wa.bottom - wa.top),
        _ => (wa.left, wa.bottom - cpx, wa.right - wa.left, cpx),
    };
    unsafe {
        let _ = SetWindowPos(d.hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
    }
    let _ = d.gfx.resize(w.max(1) as u32, h.max(1) as u32);
    d.scale = scale;
    d.edge = cfg.edge;
    (d.w, d.h) = (w as f32 / scale, h as f32 / scale);
    d.region = (0, 0, 0, 0);
    d.dirty = true;
}

/// The shelf's distance from the screen edge: the user's setting, except a full-length (Taskbar)
/// shelf, which sits on the edge.
fn edge_gap(cfg: &DockCfg, tk: &theme::Tokens) -> f32 {
    if tk.full_width { tk.edge_gap } else { cfg.gap }
}

/// Where the unmagnified row of length `base` starts along an edge of `main_len`: `along` 0 puts
/// it at the start (left / top) with room for the shelf's padding, 0.5 centres it, 1 at the end.
pub fn row_origin(main_len: f32, base: f32, margin: f32, along: f32) -> f32 {
    let (lo, hi) = (margin, main_len - base - margin);
    if hi <= lo { (main_len - base) / 2.0 } else { lo + (hi - lo) * along.clamp(0.0, 1.0) }
}

/// Window depth along cross: edge gap + shelf padding + the tallest icon (magnified, or
/// bouncing) + room for the hover label.
fn window_cross(cfg: &DockCfg, tk: &theme::Tokens) -> f32 {
    edge_gap(cfg, tk) + cfg.tile * (tk.pad + cfg.mag_lift) + cfg.max.max(cfg.tile * 1.85) + 8.0 + 30.0 + 10.0
}

/// "Hide Windows taskbar": turns on the taskbar's own auto-hide while the dock runs, remembering
/// what it was, and hides the taskbar windows too, so it doesn't slide up over a bottom dock.
/// Explorer may show them again (restart, Start menu, display change): `sync` (TaskbarCreated,
/// wake, display change) and a 10 s timer hide them again. Everything is put back when the
/// option or the dock is turned off, when Piko quits, and from the panic hook.
pub mod taskbar {
    use crate::store::DockCfg;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
    use windows::core::w;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::Shell::{SHAppBarMessage, ABM_GETSTATE, ABM_SETSTATE, APPBARDATA};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, FindWindowW, IsWindowVisible, ShowWindow, SW_HIDE, SW_SHOWNA};

    const ABS_AUTOHIDE: u32 = 1;
    /// What to put back if Piko crashes while the taskbar is hidden (u32::MAX: nothing).
    static SAVED: AtomicU32 = AtomicU32::new(u32::MAX);
    /// Piko hid the taskbar windows (so only Piko shows them again).
    static HIDDEN: AtomicBool = AtomicBool::new(false);

    fn remember(cfg: &DockCfg) {
        SAVED.store(cfg.taskbar_saved.unwrap_or(u32::MAX), Relaxed);
    }

    /// From the panic hook: never leave the user without a taskbar (the App may be mid-borrow).
    pub fn emergency_restore() {
        let s = SAVED.swap(u32::MAX, Relaxed);
        if s != u32::MAX {
            set(s);
        }
        show_bars();
        super::taskband::restore_after_exit();
    }

    fn state() -> u32 {
        let mut d = APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, ..Default::default() };
        unsafe { SHAppBarMessage(ABM_GETSTATE, &mut d) as u32 }
    }

    fn set(s: u32) {
        let mut d = APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, lParam: LPARAM(s as isize), ..Default::default() };
        unsafe {
            SHAppBarMessage(ABM_SETSTATE, &mut d);
        }
    }

    /// The taskbar on the main display and one per other display.
    fn bars() -> Vec<HWND> {
        let mut v: Vec<HWND> = unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }.into_iter().collect();
        let mut after = None;
        while let Ok(h) = unsafe { FindWindowExW(None, after, w!("Shell_SecondaryTrayWnd"), None) } {
            v.push(h);
            after = Some(h);
            if v.len() > 16 {
                break;
            }
        }
        v
    }

    /// Explorer shows a taskbar again now and then (the pointer at the screen's bottom edge, where
    /// the dock is, a notification, Win+T, a display change): it is hidden again the moment it
    /// shows, from a thread of its own, so a busy Piko never leaves it up.
    fn watch() {
        static WATCHING: AtomicBool = AtomicBool::new(false);
        if WATCHING.swap(true, Relaxed) {
            return;
        }
        let _ = std::thread::Builder::new().name("piko-taskbar".into()).spawn(|| unsafe {
            use windows::Win32::UI::Accessibility::SetWinEventHook;
            use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, EVENT_OBJECT_SHOW, MSG, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS};
            let hook = SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, None, Some(shown), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
            if hook.is_invalid() {
                WATCHING.store(false, Relaxed);
                return;
            }
            let mut m = MSG::default();
            while GetMessageW(&mut m, None, 0, 0).as_bool() {}
        });
    }

    unsafe extern "system" fn shown(_: windows::Win32::UI::Accessibility::HWINEVENTHOOK, _: u32, h: HWND, id_object: i32, id_child: i32, _: u32, _: u32) {
        use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, OBJID_WINDOW};
        if id_object != OBJID_WINDOW.0 || id_child != 0 || !HIDDEN.load(Relaxed) {
            return;
        }
        let mut class = [0u16; 24];
        let n = unsafe { GetClassNameW(h, &mut class) } as usize;
        if is_bar(&class[..n]) {
            unsafe {
                let _ = ShowWindow(h, SW_HIDE);
            }
        }
    }

    /// A taskbar's window class (UTF-16).
    pub(super) fn is_bar(class: &[u16]) -> bool {
        let c = String::from_utf16_lossy(class);
        c == "Shell_TrayWnd" || c == "Shell_SecondaryTrayWnd"
    }

    fn hide_bars() {
        watch();
        for h in bars() {
            if unsafe { IsWindowVisible(h) }.as_bool() {
                unsafe {
                    let _ = ShowWindow(h, SW_HIDE);
                }
            }
        }
        HIDDEN.store(true, Relaxed);
    }

    /// Show the taskbars again, only if Piko hid them.
    fn show_bars() {
        if HIDDEN.swap(false, Relaxed) {
            for h in bars() {
                unsafe {
                    let _ = ShowWindow(h, SW_SHOWNA);
                }
            }
        }
    }

    /// The auto-hide state to set while hiding (None: already right).
    pub(super) fn held(cur: u32, saved: Option<u32>) -> Option<u32> {
        (saved.is_some() && cur & ABS_AUTOHIDE == 0).then_some(cur | ABS_AUTOHIDE)
    }

    /// The Settings button: hide (saving the current state) or restore.
    pub fn toggle(cfg: &mut DockCfg) {
        match cfg.taskbar_saved.take() {
            Some(old) => {
                set(old);
                show_bars();
                super::taskband::release();
            }
            None => {
                let old = state();
                cfg.taskbar_saved = Some(old);
                set(old | ABS_AUTOHIDE);
                hide_bars();
            }
        }
        remember(cfg);
    }

    /// While the dock runs (and every 10 s): keep the taskbar hidden if the user asked for it.
    pub fn hold(cfg: &DockCfg) {
        remember(cfg);
        if cfg.taskbar_saved.is_none() {
            return;
        }
        // Apps' progress bars come to the dock while the taskbar can't show them (and again after
        // Explorer restarts and takes them back).
        super::taskband::claim();
        if let Some(s) = held(state(), cfg.taskbar_saved) {
            set(s);
        }
        hide_bars();
    }

    /// Piko is quitting: put the taskbar back but keep the choice for next time.
    /// From the watchdog: Piko is gone, so its `HIDDEN` flag is too. Puts the saved auto-hide
    /// state back and shows every taskbar.
    pub fn guard_restore(saved: u32) {
        set(saved);
        for h in bars() {
            unsafe {
                let _ = ShowWindow(h, SW_SHOWNA);
            }
        }
    }

    pub fn release(cfg: &DockCfg) {
        if let Some(old) = cfg.taskbar_saved {
            set(old);
        }
        show_bars();
        super::taskband::release();
    }
}

// ---------------- watchdog ----------------

/// Starts `piko.exe --guard <pid>`: a tiny process that outlives a Piko killed from Task Manager
/// (no panic hook runs then) and puts the taskbar and window animations back.
pub fn spawn_guard() {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).args(["--guard", &std::process::id().to_string()]).creation_flags(CREATE_NO_WINDOW).spawn();
    }
}

/// `--guard <pid>` on the command line.
pub fn guard_arg() -> Option<u32> {
    let mut args = std::env::args().skip(1);
    (args.next()? == "--guard").then(|| args.next()?.parse().ok()).flatten()
}

/// The watchdog: waits for Piko `pid` to end. A clean quit (exit code 0) has put everything back
/// itself; anything else (killed, crashed) leaves it to this.
pub fn guard(pid: u32) {
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, WaitForSingleObject, INFINITE, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE};
    let code = unsafe {
        let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return };
        let mut code = 0u32;
        let ok = WaitForSingleObject(h, INFINITE) == WAIT_OBJECT_0 && GetExitCodeProcess(h, &mut code).is_ok();
        let _ = CloseHandle(h);
        if !ok {
            return;
        }
        code
    };
    if code == 0 {
        return;
    }
    flight::release_everywhere();
    taskband::restore_after_exit();
    // Read-only: the state file as Piko last saved it.
    let saved = crate::store::data_dir()
        .and_then(|d| std::fs::read_to_string(d.join("state.json")).ok())
        .and_then(|t| serde_json::from_str::<serde_json::Value>(t.trim_start_matches('\u{feff}')).ok())
        .and_then(|v| v["dock"]["taskbar_saved"].as_u64());
    if let Some(s) = saved {
        taskbar::guard_restore(s as u32);
    }
}

// ---------------- running apps ----------------

fn bin_full() -> bool {
    use windows::Win32::UI::Shell::{SHQueryRecycleBinW, SHQUERYRBINFO};
    let mut q = SHQUERYRBINFO { cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
    unsafe { SHQueryRecycleBinW(windows::core::PCWSTR::null(), &mut q).is_ok() && q.i64NumItems > 0 }
}

fn refresh(a: &mut App) {
    refresh_without(a, None);
}

/// `refresh`, leaving out a window that is on its way out (it still exists while Windows says so).
fn refresh_without(a: &mut App, gone: Option<HWND>) {
    let has_bin = a.store.dock.items.iter().any(|i| i.kind == DockKind::RecycleBin);
    let genie = genie_on(a);
    apps::OTHER_DESKTOPS.store(a.store.dock.show_other_desktops, std::sync::atomic::Ordering::Relaxed);
    if a.dock.is_some() && sync_pins(&mut a.store.dock) {
        a.store.save();
    }
    let Some(ds) = a.dock.as_mut() else { return };
    let old = std::mem::replace(&mut ds.running, apps::app_windows(&mut ds.ids));
    if let Some(g) = gone {
        ds.running.retain(|w| w.hwnd != g);
    }
    if a.store.dock.show_recents && note_recents(&mut a.store.dock, &old, &ds.running) {
        a.store.save();
    }
    // The genie: the dock's windows lose Windows' own minimize animation (it would play first),
    // and where each one is gets noted (a minimizing window no longer says).
    let hwnds: Vec<HWND> = ds.running.iter().map(|w| w.hwnd).collect();
    taskband::prune();
    if genie {
        let later = flight::calm(&hwnds);
        if let Some(d) = ds.wins.first() {
            if later {
                // Windows only just shown keep their open animation; they are calmed in a moment.
                rescan_soon_hwnd(d.hwnd);
            }
            // The window in front, just calmed, is copied at once for its close (closing it
            // straight after opening it then animates too).
            let fg = unsafe { GetForegroundWindow() };
            if hwnds.contains(&fg) && flight::flies(fg) && !flight::has_face(fg) {
                unsafe { SetTimer(Some(d.hwnd), T_FACE, 40, None) };
            }
        }
        hwnds.iter().for_each(|h| flight::remember(*h));
        flight::prune();
    } else {
        flight::release_all();
    }
    if has_bin {
        // The Recycle Bin's icon shows whether it's empty: fetch it again when that changes.
        let full = bin_full();
        if ds.bin_full.is_some_and(|f| f != full) {
            crate::sys::spawn_icons(vec![(icon_key(RECYCLE_BIN), RECYCLE_BIN.into())], icon_px() as i32);
        }
        ds.bin_full = Some(full);
    }
    rebuild(a);
}

/// Rebuild the row from the dock items and the running apps, keeping animations by key.
pub fn rebuild(a: &mut App) {
    let badges: HashMap<String, u32> = if a.store.dock.badges {
        let mut m = HashMap::new();
        for n in a.visible_notes() {
            *m.entry(n.aumid.to_lowercase()).or_insert(0) += 1;
        }
        m
    } else {
        HashMap::new()
    };
    let cfg = &a.store.dock;
    let names = &a.apps;
    let Some(ds) = a.dock.as_mut() else { return };
    // One row for every dock, or, with "each display's own windows", one per dock from the windows
    // on its display.
    let rows: Vec<Vec<Slot>> = if cfg.mode == 2 && cfg.per_display && ds.wins.len() > 1 {
        let all = std::mem::take(&mut ds.running);
        let mons: Vec<HMONITOR> = ds.wins.iter().map(|d| d.mon).collect();
        let rows = by_display(&all, &mons, |h| unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) })
            .into_iter()
            .map(|running| {
                ds.running = running;
                compute_slots(ds, cfg, names, &badges)
            })
            .collect();
        ds.running = all;
        rows
    } else {
        vec![compute_slots(ds, cfg, names, &badges); ds.wins.len().max(1)]
    };
    let live: HashSet<String> = rows.iter().flatten().map(|s| s.key.clone()).collect();
    ds.attention.retain(|k| live.contains(k.as_str()));
    if ds.focus.as_ref().is_some_and(|f| !live.contains(f.1.as_str())) {
        ds.focus = None;
    }
    for (d, slots) in ds.wins.iter_mut().zip(rows) {
        apply_slots(d, slots);
    }
    // Launched: stop bouncing once a window shows up, on any display (the current bounce lands first).
    let open: HashSet<String> = ds.slots().filter(|s| !s.windows.is_empty()).map(|s| s.key.clone()).collect();
    for (_, f) in ds.wins.iter_mut().flat_map(|d| d.fx.iter_mut()).filter(|(k, _)| open.contains(*k)) {
        if let Some(b) = f.bounce.as_mut().filter(|b| b.cycles == u32::MAX) {
            b.stop();
        }
    }
    // Live tiles redraw every half minute (the clock's hands, the date at midnight).
    if let Some(d) = ds.wins.first().filter(|_| ds.slots().any(|s| matches!(s.live, 1 | 2))) {
        unsafe { SetTimer(Some(d.hwnd), T_MINUTE, 30_000, None) };
    }
    request_icons(a);
    uia::changed(a);
}

/// The windows on each of `mons`, in order (`mon_of` says where a window is).
fn by_display(all: &[apps::WinApp], mons: &[HMONITOR], mon_of: impl Fn(HWND) -> HMONITOR) -> Vec<Vec<apps::WinApp>> {
    mons.iter().map(|m| all.iter().filter(|w| mon_of(w.hwnd) == *m).cloned().collect()).collect()
}

/// Pins made or removed on the Windows taskbar since the dock last looked come to the dock, as in
/// Muelle (Start's "Pin to taskbar" still works while Piko hides it). The first look only notes
/// them: the dock was seeded from them already. `true` if the dock changed.
fn apply_pins(cfg: &mut DockCfg, current: Vec<String>) -> bool {
    let Some(previous) = cfg.taskbar_pins.replace(current.clone()) else { return true };
    if previous == current {
        return false;
    }
    let has = |cfg: &DockCfg, id: &str| cfg.items.iter().any(|it| matches!(&it.kind, DockKind::App { app } if app.eq_ignore_ascii_case(id)));
    for id in current.iter().filter(|id| !previous.contains(id)) {
        if !has(cfg, id) {
            // With the apps, before the trailing files, folders and the Recycle Bin.
            let at = cfg.items.iter().rposition(|i| matches!(i.kind, DockKind::App { .. } | DockKind::Group { .. })).map_or(0, |p| p + 1);
            cfg.add(at, DockKind::App { app: id.clone() });
        }
    }
    for id in previous.iter().filter(|id| !current.contains(id)) {
        cfg.items.retain(|it| !matches!(&it.kind, DockKind::App { app } if app.eq_ignore_ascii_case(id)));
    }
    true
}

/// The taskbar pin folder's listing (names and times): reading the shortcuts only when it changes.
fn pins_signature() -> Vec<(std::ffi::OsString, Option<std::time::SystemTime>)> {
    let Some(base) = std::env::var_os("APPDATA") else { return Vec::new() };
    let dir = std::path::PathBuf::from(base).join("Microsoft\\Internet Explorer\\Quick Launch\\User Pinned\\TaskBar");
    let mut v: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| (e.file_name(), e.metadata().ok().and_then(|m| m.modified().ok()))).collect();
    v.sort();
    v
}

/// `apply_pins` when the taskbar's pins changed. `true` if the dock changed.
fn sync_pins(cfg: &mut DockCfg) -> bool {
    thread_local! {
        static SEEN: std::cell::RefCell<Option<Vec<(std::ffi::OsString, Option<std::time::SystemTime>)>>> = const { std::cell::RefCell::new(None) };
    }
    let sig = pins_signature();
    if SEEN.with(|s| s.borrow().as_ref() == Some(&sig)) && cfg.taskbar_pins.is_some() {
        return false;
    }
    SEEN.with(|s| *s.borrow_mut() = Some(sig));
    apply_pins(cfg, taskbar_pins())
}

/// "Downloads on the dock": adds the Downloads folder (a stack) before the Recycle Bin, removes the
/// one it added when turned off, and turns itself off if that tile was removed by hand. A Downloads
/// tile the user added themselves is never touched. `true` if the dock changed.
fn reconcile_downloads(cfg: &mut DockCfg, path: Option<String>) -> bool {
    let present = |cfg: &DockCfg, id: u32| cfg.items.iter().any(|i| i.id == id);
    match (cfg.show_downloads, cfg.downloads_item) {
        (true, None) => {
            let Some(path) = path else { return false };
            let at = cfg.items.iter().position(|i| i.kind == DockKind::RecycleBin).unwrap_or(cfg.items.len());
            cfg.downloads_item = Some(cfg.add(at, DockKind::File { path }));
            true
        }
        (true, Some(id)) if !present(cfg, id) => {
            (cfg.show_downloads, cfg.downloads_item) = (false, None);
            true
        }
        (false, Some(id)) => {
            cfg.items.retain(|i| i.id != id);
            cfg.downloads_item = None;
            true
        }
        _ => false,
    }
}

fn downloads_dir() -> Option<String> {
    use windows::Win32::UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath, KNOWN_FOLDER_FLAG};
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Downloads, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
        s
    }
}

/// Recently closed apps: an unpinned app whose last window just went joins the front of
/// `cfg.recent` (three at most, as on the Mac); one that runs again leaves it. `true` if it changed.
fn note_recents(cfg: &mut DockCfg, old: &[apps::WinApp], now: &[apps::WinApp]) -> bool {
    let running: HashSet<String> = now.iter().map(apps::identity).collect();
    let before = cfg.recent.clone();
    cfg.recent.retain(|r| !running.contains(r));
    for w in old {
        let id = apps::identity(w);
        let pinned = cfg.items.iter().any(|it| match &it.kind {
            DockKind::App { app } => apps::matches(app, w),
            DockKind::Group { apps: ids, .. } => ids.iter().any(|app| apps::matches(app, w)),
            _ => false,
        });
        if !running.contains(&id) && !pinned {
            cfg.recent.retain(|r| r != &id);
            cfg.recent.insert(0, id);
        }
    }
    cfg.recent.truncate(recents(cfg));
    cfg.recent != before
}

/// The choices for how many recently closed apps the dock keeps.
pub const RECENT_COUNTS: [u8; 4] = [1, 3, 5, 8];

/// How many recently closed apps the dock keeps.
fn recents(cfg: &DockCfg) -> usize {
    cfg.recents.clamp(1, RECENT_COUNTS[RECENT_COUNTS.len() - 1]) as usize
}

/// A pinned app's name and icon source: its Start entry's, also when it was pinned by its program
/// (which an update can move, see `apps::current`), else the program's own.
fn face(names: &[crate::launcher::AppEntry], expand: &mut impl FnMut(&str) -> String, app: &str) -> (String, String) {
    let path = std::path::Path::new(app).is_absolute();
    let entry = names.iter().find(|e| e.id.eq_ignore_ascii_case(app)).or_else(|| {
        let program = apps::WinApp { hwnd: HWND::default(), aumid: None, exe: app.to_lowercase() };
        names.iter().filter(|_| path).find(|e| apps::matches_expanded(&e.id, &expand(&e.id), &program))
    });
    match entry {
        Some(e) => (e.name.clone(), crate::launcher::shell_path(&e.id)),
        None => (if app == START { "Start".into() } else { stem(app) }, if path { app.to_string() } else { crate::launcher::shell_path(app) }),
    }
}

fn compute_slots(ds: &mut Docks, cfg: &DockCfg, names: &[crate::launcher::AppEntry], badges: &HashMap<String, u32>) -> Vec<Slot> {
    let mut cache = std::mem::take(&mut ds.expanded);
    let mut expand = |id: &str| -> String { cache.entry(id.to_string()).or_insert_with(|| apps::match_key(id)).clone() };
    let minimized = |ws: &[HWND]| !ws.is_empty() && ws.iter().all(|h| unsafe { IsIconic(*h).as_bool() });
    let mut claimed = vec![false; ds.running.len()];
    let mut slots = Vec::new();
    for it in &cfg.items {
        let mut s = Slot::blank(format!("i{}", it.id), SlotKind::App);
        s.item = Some(it.id);
        match &it.kind {
            DockKind::App { app } => {
                let ex = expand(app);
                for (i, w) in ds.running.iter().enumerate() {
                    if apps::matches_expanded(app, &ex, w) {
                        claimed[i] = true;
                        s.windows.push(w.hwnd);
                    }
                }
                let (name, icon) = face(names, &mut expand, app);
                s.name = it.label.clone().unwrap_or(name);
                s.icon = icon;
                s.badge = badges.get(&app.to_lowercase()).copied().unwrap_or(0);
                s.minimized = minimized(&s.windows);
                s.app = Some(app.clone());
            }
            DockKind::File { path } => {
                s.kind = if std::path::Path::new(path).is_dir() { SlotKind::Folder } else { SlotKind::File };
                s.name = it.label.clone().unwrap_or_else(|| stem(path));
                s.icon = path.clone();
            }
            DockKind::RecycleBin => {
                s.kind = SlotKind::Bin;
                s.name = it.label.clone().unwrap_or_else(|| "Recycle Bin".into());
                s.icon = RECYCLE_BIN.into();
            }
            DockKind::Separator => s.kind = SlotKind::Separator,
            DockKind::Spacer { w } => s.kind = SlotKind::Spacer(*w),
            DockKind::Group { name, apps: ids } => {
                s.kind = SlotKind::Group;
                s.name = it.label.clone().unwrap_or_else(|| name.clone());
                for app in ids {
                    let ex = expand(app);
                    let (name, icon) = face(names, &mut expand, app);
                    let mut m = Member { id: app.clone(), name, icon, windows: Vec::new() };
                    for (i, w) in ds.running.iter().enumerate() {
                        if apps::matches_expanded(app, &ex, w) {
                            claimed[i] = true;
                            m.windows.push(w.hwnd);
                        }
                    }
                    s.windows.extend(m.windows.iter().copied());
                    s.members.push(m);
                }
            }
        }
        if cfg.only_running && s.kind == SlotKind::App && s.windows.is_empty() {
            continue;
        }
        slots.push(s);
    }
    // Running apps that aren't pinned, after a separator, in the order they started — before the
    // Recycle Bin and anything after it, as on the Mac.
    let mut extra: Vec<Slot> = Vec::new();
    for (i, w) in ds.running.iter().enumerate() {
        if claimed[i] {
            continue;
        }
        let id = apps::identity(w);
        if let Some(s) = extra.iter_mut().find(|s| s.app.as_deref() == Some(id.as_str())) {
            s.windows.push(w.hwnd);
            continue;
        }
        let entry = names.iter().find(|e| apps::matches_expanded(&e.id, &expand(&e.id), w));
        let mut s = Slot::blank(format!("r{id}"), SlotKind::App);
        s.name = entry.map(|e| e.name.clone()).unwrap_or_else(|| stem(&w.exe));
        s.icon = match (entry, &w.aumid) {
            (Some(e), _) => crate::launcher::shell_path(&e.id),
            (None, Some(a)) if a.contains('!') => crate::launcher::shell_path(a),
            _ => w.exe.clone(),
        };
        s.badge = w.aumid.as_ref().and_then(|a| badges.get(&a.to_lowercase())).copied().unwrap_or(0);
        s.app = Some(id);
        s.windows.push(w.hwnd);
        extra.push(s);
    }
    ds.expanded = cache;
    for s in extra.iter_mut() {
        s.minimized = minimized(&s.windows);
    }
    for s in slots.iter_mut().chain(extra.iter_mut()) {
        s.live = live_kind(s);
    }
    ds.order.retain(|k| extra.iter().any(|s| &s.key == k));
    for s in &extra {
        if !ds.order.contains(&s.key) {
            ds.order.push(s.key.clone());
        }
    }
    extra.sort_by_key(|s| ds.order.iter().position(|k| k == &s.key));
    // Recently closed apps after the open ones: no dot, a click starts them again.
    if cfg.show_recents {
        for id in cfg.recent.iter().take(recents(cfg)) {
            if extra.iter().any(|s| s.app.as_deref() == Some(id.as_str())) {
                continue;
            }
            let entry = names.iter().find(|e| e.id.eq_ignore_ascii_case(id) || ds.expanded.get(&e.id).is_some_and(|x| *x == id.to_lowercase()));
            let mut s = Slot::blank(format!("r{id}"), SlotKind::App);
            s.name = entry.map(|e| e.name.clone()).unwrap_or_else(|| stem(id));
            s.icon = match entry {
                Some(e) => crate::launcher::shell_path(&e.id),
                None if id.contains('!') => crate::launcher::shell_path(id),
                None => id.clone(),
            };
            s.app = Some(id.clone());
            extra.push(s);
        }
    }
    if !extra.is_empty() {
        // With the apps, before the trailing group of files, folders and the Recycle Bin (and the
        // separator in front of it), as on the Mac.
        let doc = |s: &Slot| !matches!(s.kind, SlotKind::App);
        let mut tail = slots.len();
        while tail > 0 && doc(&slots[tail - 1]) {
            tail -= 1;
        }
        if tail == slots.len() || slots[tail..].iter().all(|s| matches!(s.kind, SlotKind::Separator | SlotKind::Spacer(_))) {
            tail = slots.len();
        }
        let mut at = tail;
        // One divider: none if the user's own separator already sits right there.
        if at > 0 && slots[at - 1].kind != SlotKind::Separator {
            slots.insert(at, Slot::blank("sep".into(), SlotKind::Separator));
            at += 1;
        }
        for (n, s) in extra.into_iter().enumerate() {
            slots.insert(at + n, s);
        }
    }
    if cfg.show_minimized {
        add_minimized(&mut slots, &ds.running);
    }
    slots
}

/// `show_minimized`: each minimized window gets a tile of its own with its live thumbnail, in
/// the dock's right section before the Recycle Bin, as on the Mac. It stays in its app's tile
/// too (the app is still open).
fn add_minimized(slots: &mut Vec<Slot>, running: &[apps::WinApp]) {
    let mins: Vec<Slot> = running
        .iter()
        .filter(|w| unsafe { IsIconic(w.hwnd).as_bool() })
        .map(|w| {
            let mut s = Slot::blank(format!("w{}", w.hwnd.0 as isize), SlotKind::Window);
            let owner = slots.iter().find(|o| o.kind == SlotKind::App && o.windows.contains(&w.hwnd));
            s.name = crate::dock::preview::title(w.hwnd);
            if s.name.is_empty() {
                s.name = owner.map(|o| o.name.clone()).unwrap_or_default();
            }
            s.icon = owner.map(|o| o.icon.clone()).unwrap_or_else(|| w.exe.clone());
            s.app = owner.and_then(|o| o.app.clone());
            s.windows.push(w.hwnd);
            s
        })
        .collect();
    if mins.is_empty() {
        return;
    }
    let mut at = slots.len();
    if slots.last().is_some_and(|s| s.kind == SlotKind::Bin) {
        at -= 1;
    }
    if at > 0 && slots[at - 1].kind != SlotKind::Separator {
        slots.insert(at, Slot::blank("sepw".into(), SlotKind::Separator));
        at += 1;
    }
    for (n, s) in mins.into_iter().enumerate() {
        slots.insert(at + n, s);
    }
}

/// Keeps each minimized-window tile's DWM thumbnail on its tile (they move and magnify), and
/// drops the thumbnails of tiles that are gone. DWM draws them over the dock's own drawing.
fn sync_window_thumbs(d: &mut Dock, flying: &HashSet<isize>) {
    use windows::Win32::Graphics::Dwm::*;
    let mut seen = HashSet::new();
    let mut wr = RECT::default();
    unsafe {
        let _ = GetWindowRect(d.hwnd, &mut wr);
    }
    let shown = (d.reveal.value.clamp(0.0, 1.0) * 255.0) as u8;
    for i in 0..d.slots.len().min(d.lay.x.len()) {
        let s = &d.slots[i];
        let (SlotKind::Window, Some(&h)) = (s.kind, s.windows.first()) else { continue };
        let k = h.0 as isize;
        seen.insert(k);
        let thumb = match d.thumbs.get(&k) {
            Some(t) => *t,
            None => match unsafe { DwmRegisterThumbnail(d.hwnd, h) } {
                Ok(t) => {
                    d.thumbs.insert(k, t);
                    t
                }
                Err(_) => continue,
            },
        };
        let src = unsafe { DwmQueryThumbnailSourceSize(thumb) }.unwrap_or_default();
        let aspect = src.cx.max(1) as f32 / src.cy.max(1) as f32;
        // The tile's icon area, shrunk a little, at the window's proportions.
        let r = d.slot_screen(i);
        let inset = r[2] * 0.06;
        let fit = flight::fit([r[0] + inset - wr.left as f32, r[1] + inset - wr.top as f32, r[2] - 2.0 * inset, r[3] - 2.0 * inset], aspect);
        let appear = d.fx_appear(&s.key);
        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
            rcDestination: fit,
            opacity: (shown as f32 * appear) as u8,
            // Hidden while the genie flies the window in or out: it is the flight's picture.
            fVisible: (d.reveal.value > 0.02 && appear > 0.05 && !s.leaving && !flying.contains(&k)).into(),
            fSourceClientAreaOnly: false.into(),
            ..Default::default()
        };
        unsafe {
            let _ = DwmUpdateThumbnailProperties(thumb, &props);
        }
    }
    d.thumbs.retain(|k, t| {
        let keep = seen.contains(k);
        if !keep {
            unsafe {
                let _ = DwmUnregisterThumbnail(*t);
            }
        }
        keep
    });
}

/// Give one window the new row: removed slots shrink out where they were, new ones grow in,
/// moved ones slide from their old place.
fn apply_slots(d: &mut Dock, mut slots: Vec<Slot>) {
    let first = d.slots.is_empty();
    if d.lay.x.len() == d.slots.len() && !first {
        d.flip = Some(d.slots.iter().enumerate().map(|(i, s)| (s.key.clone(), d.lay.x[i])).collect());
    }
    for (i, old) in d.slots.iter().enumerate() {
        if !slots.iter().any(|s| s.key == old.key) && d.fx.get(&old.key).is_some_and(|f| f.appear.value > 0.01) {
            let mut g = old.clone();
            g.leaving = true;
            slots.insert(i.min(slots.len()), g);
        }
    }
    for s in &slots {
        let f = d.fx.entry(s.key.clone()).or_insert_with(|| Fx::new(if first { 1.0 } else { 0.0 }));
        if s.leaving {
            f.appear.to(0.0, if f.gone { sp(0.3, 0.0) } else { sp(0.18, 0.0) });
        } else {
            f.appear.to(1.0, sp(0.4, 0.15));
        }
        f.dot.to(if s.windows.is_empty() { 0.0 } else { 1.0 }, sp(0.25, 0.2));
    }
    let live: HashSet<&str> = slots.iter().map(|s| s.key.as_str()).collect();
    d.fx.retain(|k, _| live.contains(k.as_str()));
    if d.hot.as_deref().is_some_and(|k| !live.contains(k)) {
        d.hot = None;
    }
    d.slots = slots;
    d.dirty = true;
}

fn stem(p: &str) -> String {
    let s = p.trim_end_matches(['\\', '/']);
    let s = s.rsplit(['\\', '/']).next().unwrap_or(s);
    let s = if s.ends_with(':') { s } else { s.rsplit_once('.').map_or(s, |(a, _)| if a.is_empty() { s } else { a }) };
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

fn request_icons(a: &mut App) {
    let Some(ds) = a.dock.as_ref() else { return };
    let px = icon_px_for(&a.store.dock, ds.wins.iter().map(|d| d.scale));
    // Another size (a display with another scale came or went): all again, the old ones shown until
    // the new ones are in.
    let resized = ICON_PX.swap(px, std::sync::atomic::Ordering::Relaxed) != px;
    let srcs = ds.slots().flat_map(|s| std::iter::once(s.icon.as_str()).chain(s.members.iter().map(|m| m.icon.as_str())));
    let mut asked = HashSet::new();
    let want: Vec<(u64, String)> = srcs.filter(|p| !p.is_empty()).map(|p| (icon_key(p), p.to_string())).filter(|(k, _)| asked.insert(*k) && (resized || !a.thumbs.contains_key(k)) && (a.icon_req.insert(*k) || resized)).collect();
    crate::sys::spawn_icons(want, icon_px() as i32);
}

// ---------------- frame ----------------

pub fn needs_frame(a: &App) -> bool {
    a.dock.as_ref().is_some_and(|ds| !ds.flights.is_empty() || !ds.closings.is_empty() || ds.wins.iter().any(|d| d.needs_frame()))
}

pub fn frame(a: &mut App) {
    step_flights(a);
    if !needs_frame(a) {
        return;
    }
    let cfg = &a.store.dock;
    let style = crate::ui::dock::Style { transparency: a.transparency && !a.store.settings.solid, dark: a.theme_dark(), high_contrast: a.high_contrast, anim_ok: a.anim_ok };
    let Some(ds) = a.dock.as_mut() else { return };
    let focus = ds.focus.clone();
    let user_hidden = ds.user_hidden;
    let flying: HashSet<isize> = ds.flights.iter().map(|f| f.hwnd.0 as isize).collect();
    for (wi, d) in ds.wins.iter_mut().enumerate() {
        if !d.needs_frame() {
            continue;
        }
        let show = !auto_hides(cfg, user_hidden, d) || d.tuck.peek;
        if d.moving && d.reveal.value < 0.02 {
            d.moving = false;
            place(d, cfg, &ds.tk);
            if show {
                reveal(d, true, cfg.slide);
            }
        }
        let now = Instant::now();
        let dt = (now - d.last).as_secs_f32().min(1.0 / 30.0);
        d.last = now;
        for s in [&mut d.intensity, &mut d.reveal, &mut d.label] {
            s.step(dt);
        }
        if cfg.mag_style != 2 {
            d.intensity.value = d.intensity.value.clamp(0.0, 1.0); // no overshoot, even mid-retarget
        }
        if d.full && d.shown && d.hidden() && d.reveal.value < 0.02 {
            present(d, false); // nothing of it over a game or a video, not even the strip
        }
        ease(&mut d.pm, smooth_tau(cfg.smoothing), dt);
        for f in d.fx.values_mut() {
            for s in f.springs() {
                s.step(dt);
            }
            if f.bounce.as_ref().is_some_and(|b| b.done()) {
                f.bounce = None;
            }
        }
        d.poofs.retain(|p| p.start.elapsed().as_secs_f32() < POOF_SECS);
        // Removed slots are dropped once they've shrunk away.
        let gone: Vec<String> = d.slots.iter().filter(|s| s.leaving && d.fx.get(&s.key).is_none_or(|f| f.appear.settled() && f.appear.value < 0.01)).map(|s| s.key.clone()).collect();
        if !gone.is_empty() {
            d.slots.retain(|s| !gone.contains(&s.key));
            d.fx.retain(|k, _| !gone.contains(k));
        }
        let mut lay = layout(d, cfg, &ds.tk, style.anim_ok);
        // Reorders: every slot that moved slides from where it was drawn (FLIP).
        if let Some(prev) = d.flip.take() {
            for (i, s) in d.slots.iter().enumerate() {
                let Some(f) = d.fx.get_mut(&s.key) else { continue };
                if let Some(&old) = prev.get(&s.key) {
                    let delta = old - lay.x[i];
                    if delta.abs() > 1.0 && style.anim_ok {
                        f.shift.snap(delta);
                        f.shift.to(0.0, sp(0.28, 0.1));
                    }
                }
            }
        }
        // A dropped tile settles from where it was let go.
        if let Some((key, m, c)) = d.settle.take() {
            if let (Some(i), true) = (d.slots.iter().position(|s| s.key == key), style.anim_ok) {
                if let Some(f) = d.fx.get_mut(&key) {
                    f.shift.snap(m - lay.centre(i));
                    f.shift.to(0.0, sp(0.35, 0.2));
                    f.rise.snap((c - (lay.icon_base() + lay.t * lay.s[i] / 2.0)).max(0.0));
                    f.rise.to(0.0, sp(0.35, 0.2));
                }
            }
        }
        for (i, s) in d.slots.iter().enumerate() {
            if let Some(f) = d.fx.get(&s.key) {
                lay.x[i] += f.shift.value;
                lay.lift[i] += f.rise.value;
            }
        }
        d.lay = lay;
        update_region(d);
        watch(d, cfg);
        let fkey = focus.as_ref().filter(|f| f.0 == wi).map(|f| f.1.as_str());
        // A surface that won't draw right now (GPU reset, secure desktop) gets another try next frame.
        d.dirty = !crate::ui::dock::draw(d, cfg, &ds.tk, &a.thumbs, style, &ds.attention, fkey);
        if !d.thumbs.is_empty() || d.slots.iter().any(|s| s.kind == SlotKind::Window) {
            sync_window_thumbs(d, &flying);
        }
    }
}

fn layout(d: &Dock, cfg: &DockCfg, tk: &theme::Tokens, anim_ok: bool) -> Lay {
    let main_len = d.main_len();
    // An icon's cell along the row follows the icon (the dock's size across the edge doesn't
    // space them out), plus the spacing; all in tiles, so it shrinks with the row when it must fit.
    let space = (cfg.icon_px() / crate::store::ICON_FILL + cfg.spacing) / cfg.tile.max(1.0);
    let cell = |s: &Slot| s.units() * d.fx_appear(&s.key) * if s.icon_like() { space } else { 1.0 };
    let units: f32 = d.slots.iter().map(cell).sum::<f32>() + 0.2;
    let room = if cfg.magnify { 2.0 * (cfg.max - cfg.tile).max(0.0) } else { 0.0 };
    let t = geom::fit_tile(units, 0.0, main_len - room - 24.0, cfg.tile);
    // Cells of whole pixels: every icon rests at the same place in its pixels, every gap is equal.
    let space = (space * t * d.scale).floor().max(1.0) / (t * d.scale);
    let cell = |s: &Slot| s.units() * d.fx_appear(&s.key) * if s.icon_like() { space } else { 1.0 };
    let m = if cfg.magnify { cfg.max * t / cfg.tile } else { t };
    let items: Vec<geom::Item> = d.slots.iter().map(|s| geom::Item { w: cell(s) * t, grows: s.icon_like() }).collect();
    let base: f32 = items.iter().map(|i| i.w).sum();
    // Magnify by the cell along the row (so neighbours make room for the bigger icon).
    let p = geom::Params { tile: space * t, max: m * space, radius: cfg.wave * t * space, style: geom::Style::from_u8(cfg.mag_style), lift: cfg.mag_lift * t, bounds: (8.0, main_len - 8.0) };
    let pad = t * tk.pad_x;
    let origin = if tk.full_width { (main_len - base) / 2.0 } else { row_origin(main_len, base, pad + 12.0, cfg.along) };
    let sol = geom::solve(&items, origin, d.pointer.map(|_| d.pm.value), d.intensity.value.max(0.0), &p);
    let width = sol.width.max(t * 1.5);
    let shelf_h = t * (1.0 + 2.0 * tk.pad);
    let gap = edge_gap(cfg, tk);
    let lift = d.slots.iter().zip(&sol.lift).map(|(s, l)| l + d.fx.get(&s.key).and_then(|f| f.bounce.as_ref()).map_or(0.0, |b| b.lift() * t)).collect();
    let ghost = d.drag.as_ref().filter(|g| g.active).and_then(|g| {
        let i = d.slots.iter().position(|s| s.key == g.key)?;
        let remove = g.remove_since.is_some_and(|t| t.elapsed().as_secs_f32() >= REMOVE_HOLD);
        Some(Ghost { i, m: g.at.0 - g.grab.0, c: g.at.1 - g.grab.1, remove })
    });
    Lay {
        t,
        icon: cfg.icon_px() * t / cfg.tile.max(1.0),
        // Reduced motion, or the Fade hide style: auto-hide fades in place instead of sliding.
        off: if anim_ok && cfg.hide_style == 0 { -(1.0 - d.reveal.value) * (shelf_h + gap + 30.0) } else { 0.0 },
        // Taskbar runs the shelf the full length of the edge.
        shelf_m: if tk.full_width { 0.0 } else { sol.left - pad - (width - sol.width) / 2.0 },
        shelf_w: if tk.full_width { main_len } else { width + 2.0 * pad },
        shelf_h,
        gap,
        pad: tk.pad,
        x: sol.x,
        w: sol.w,
        s: sol.s,
        lift,
        glow: d.slots.iter().map(|s| d.fx.get(&s.key).and_then(|f| f.bounce.as_ref()).filter(|b| b.glow).map_or(0.0, |b| b.level())).collect(),
        ghost,
    }
}

/// Click-through everywhere but the dock: the shelf (and its shadow) at rest, the whole band
/// above the row while magnifying, bouncing or dragging, a 2 px strip at the edge while hidden.
fn update_region(d: &mut Dock) {
    let l = &d.lay;
    let active = (d.tracking && d.intensity.target > 0.5) || d.intensity.value > 0.002 || l.lift.iter().any(|v| *v > 0.0) || d.label.value > 0.01 || d.drag.is_some() || d.drop_at.is_some() || !d.poofs.is_empty();
    let (m0, m1, c1) = if d.hidden() && d.reveal.value < 0.02 {
        (l.shelf_m, l.shelf_m + l.shelf_w, 2.0 / d.scale)
    } else if active {
        (0.0, d.main_len(), d.cross_len())
    } else {
        (l.shelf_m - 16.0, l.shelf_m + l.shelf_w + 16.0, (l.gap + l.off.max(0.0) + l.shelf_h + 14.0).max(2.0 / d.scale))
    };
    let r = d.rect(m0, 0.0, m1 - m0, c1);
    let s = d.scale;
    let rect = ((r[0] * s).floor() as i32, (r[1] * s).floor() as i32, ((r[0] + r[2]) * s).ceil() as i32, ((r[1] + r[3]) * s).ceil() as i32);
    if rect == d.region {
        return;
    }
    d.region = rect;
    unsafe {
        let rgn = CreateRectRgn(rect.0, rect.1, rect.2, rect.3);
        SetWindowRgn(d.hwnd, Some(rgn), false); // system owns rgn now
    }
}

// ---------------- input ----------------

fn slot_at(d: &Dock, m: f32, c: f32) -> Option<usize> {
    let l = &d.lay;
    if l.x.len() != d.slots.len() {
        return None;
    }
    // Every icon's hit area runs down to the screen edge (a click on the last pixel row lands).
    (0..d.slots.len()).find(|&i| m >= l.x[i] && m < l.x[i] + l.w[i] && c <= l.icon_base() + l.t * l.s[i] + l.lift[i] + 6.0 && !d.slots[i].leaving)
}

/// How far (DIPs) the pointer is outside the band the magnified row covers (0 inside).
fn band_out(d: &Dock, m: f32, c: f32) -> f32 {
    let l = &d.lay;
    let top = l.icon_base() + (0..l.s.len()).map(|i| l.t * l.s[i] + l.lift[i]).fold(l.t, f32::max);
    let dm = (l.shelf_m - m).max(m - (l.shelf_m + l.shelf_w)).max(0.0);
    dm.max(c - top).max(0.0)
}

/// The pointer left: the wave settles back and the label goes.
fn collapse(d: &mut Dock, cfg: &DockCfg) {
    d.intensity.to(0.0, shrink(cfg));
    d.hot = None;
    d.label.to(0.0, sp(0.12, 0.0));
    d.dirty = true;
}

/// Within `halo` DIPs of the shelf (0: on it).
fn near_shelf(d: &Dock, m: f32, c: f32, halo: f32) -> bool {
    let l = &d.lay;
    m >= l.shelf_m - halo && m <= l.shelf_m + l.shelf_w + halo && c <= l.gap + l.off + l.shelf_h + halo
}

/// Magnification starts this close to the shelf (DIPs; Muelle's `ENTER_HALO`)…
const ENTER_HALO: f32 = 5.0;
/// …and ends this far past the magnified band (`LEAVE_HALO`).
const LEAVE_HALO: f32 = 15.0;

/// Pinned slots (not `skip`), in row order: (slot index, item id).
fn pinned(d: &Dock, skip: Option<u32>) -> Vec<(usize, u32)> {
    d.slots.iter().enumerate().filter(|(_, s)| !s.leaving && s.item.is_some() && s.item != skip).map(|(i, s)| (i, s.item.unwrap_or(0))).collect()
}

/// Insertion index among `pinned` for a pointer at main `m`, and where the gap is drawn.
fn insert_at(d: &Dock, pinned: &[(usize, u32)], m: f32) -> (usize, f32) {
    let l = &d.lay;
    let k = pinned.iter().filter(|(i, _)| l.centre(*i) < m).count();
    let at = match (pinned.get(k), k.checked_sub(1).and_then(|j| pinned.get(j))) {
        (Some(&(i, _)), _) => l.x[i],
        (None, Some(&(i, _))) => l.x[i] + l.w[i],
        _ => l.shelf_m + l.shelf_w / 2.0,
    };
    (k, at)
}

/// Move item `id` so it comes before the `k`th of `others` (the other pinned items, in order);
/// `k == others.len()`: right after the last of them. Items that aren't shown keep their place.
/// True if the order changed.
pub fn reorder(items: &mut Vec<DockItem>, id: u32, others: &[u32], k: usize) -> bool {
    let Some(from) = items.iter().position(|i| i.id == id) else { return false };
    let it = items.remove(from);
    let to = match others.get(k) {
        Some(b) => items.iter().position(|i| i.id == *b).unwrap_or(items.len()),
        None => others.last().and_then(|b| items.iter().position(|i| i.id == *b)).map_or(items.len(), |p| p + 1),
    };
    items.insert(to, it);
    to != from
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_GETOBJECT => {
            if let Some(r) = uia::get_object(hwnd, wp, lp) {
                return r;
            }
        }
        _ => {}
    }
    let r = crate::with_app_pub(|a| on_msg(a, hwnd, msg, wp, lp)).flatten();
    run_job(hwnd);
    if let Some(r) = r {
        return r;
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// Menus run their own message loop: shown here, after the App borrow, then acted on.
fn run_job(hwnd: HWND) {
    // A menu may lead to another (Add apps → a page of them).
    while let Some(Some(job)) = crate::with_app_pub(|a| a.dock.as_mut().and_then(|ds| ds.job.take())) {
        run_one(hwnd, job);
    }
}

fn run_one(hwnd: HWND, job: Job) {
    match job {
        Job::Apps { at, page, query } => {
            let Some(apps) = crate::with_app_pub(|a| {
                if a.apps.is_empty() {
                    a.apps = crate::launcher::list();
                }
                a.apps.clone()
            }) else {
                return;
            };
            let pages = app_pages(&apps);
            match page.and_then(|p| pages.get(p).cloned()) {
                None => {
                    // The pages, each with its first app's icon, under a search field; typing
                    // lists the matching apps instead (checked ones are in the dock).
                    let firsts: Vec<String> = pages.iter().map(|(_, r)| apps[r.start].id.clone()).collect();
                    let page_icons = app_icons(&firsts);
                    let (all, labels) = (apps.clone(), pages.clone());
                    let list = move |q: &str| {
                        // As the launcher ranks them (initials too, its most used first).
                        let uses = crate::with_app_pub(|a| a.store.launcher_uses.clone()).unwrap_or_default();
                        let found: Vec<usize> = crate::launcher::search(&all, q, &uses).into_iter().filter_map(|hit| all.iter().position(|x| x.id == hit.id)).collect();
                        let sub = match (q.trim().is_empty(), found.len()) {
                            (true, _) => format!("{} apps installed", all.len()),
                            (false, 0) => "No matches".to_string(),
                            (false, 1) => "1 app found · checked apps are in the dock".to_string(),
                            (false, n) => format!("{n} apps found · checked apps are in the dock"),
                        };
                        let mut e = vec![Entry::header("Add apps", sub, None), Entry::search("Search apps"), Entry::Sep];
                        if q.trim().is_empty() {
                            // The menu keeps its entries; the page icons are copied for each list.
                            let icons = page_icons.iter().map(|i| i.as_ref().map(|i| crate::gfx::Image::new(i.w, i.h, i.px.clone())));
                            e.extend(labels.iter().zip(icons).enumerate().map(|(i, ((label, r), img))| Entry::item(100 + i as u32, format!("{label}\t{}", r.len())).icon(crate::theme::ic::APPS).image(img)));
                        } else if found.is_empty() {
                            e.push(Entry::note("No apps match"));
                        } else {
                            let found = &found[..found.len().min(APPS_FOUND)];
                            let icons = app_icons_now(&found.iter().map(|&i| all[i].id.clone()).collect::<Vec<_>>());
                            e.extend(found.iter().zip(icons).map(|(&i, img)| Entry::check(1000 + i as u32, all[i].name.clone(), docked(&all[i].id)).image(img).icon(crate::theme::ic::APPS)));
                        }
                        e
                    };
                    let (cmd, query) = crate::menu::show_search(hwnd, query, list);
                    let next = if let Some(p) = cmd.checked_sub(1000).and_then(|i| apps.get(i as usize)) {
                        // On or off the dock; the search opens again for the next one.
                        toggle_app(at, &p.id);
                        Some(Job::Apps { at, page: None, query })
                    } else {
                        cmd.checked_sub(100).filter(|&p| (p as usize) < pages.len()).map(|p| Job::Apps { at, page: Some(p as usize), query: String::new() })
                    };
                    if let Some(job) = next {
                        crate::with_app_pub(|a| {
                            if let Some(ds) = a.dock.as_mut() {
                                ds.job = Some(job);
                            }
                        });
                    }
                }
                Some((label, r)) => {
                    let list = &apps[r];
                    let ids: Vec<String> = list.iter().map(|x| x.id.clone()).collect();
                    let icons = app_icons(&ids);
                    let mut e = vec![
                        Entry::header("Add apps", format!("{label} · checked apps are in the dock"), None),
                        Entry::Sep,
                        Entry::item(M_APPS_BACK, "All apps").icon(crate::theme::ic::BACK),
                        Entry::Sep,
                    ];
                    e.extend(list.iter().zip(icons).enumerate().map(|(i, (app, img))| Entry::check(100 + i as u32, app.name.clone(), docked(&app.id)).image(img).icon(crate::theme::ic::APPS)));
                    let cmd = crate::menu::show(hwnd, e);
                    let next = if cmd == M_APPS_BACK { Some(None) } else { None };
                    // A checked app (already in the dock) comes off; another goes on. The page
                    // opens again, for the next one.
                    let mut again = next;
                    if let Some(app) = cmd.checked_sub(100).and_then(|i| list.get(i as usize)) {
                        toggle_app(at, &app.id);
                        again = Some(page);
                    }
                    if let Some(p) = again {
                        crate::with_app_pub(|a| {
                            if let Some(ds) = a.dock.as_mut() {
                                ds.job = Some(Job::Apps { at, page: p, query: String::new() });
                            }
                        });
                    }
                }
            }
        }
        Job::Menu { win, key, at } => {
            let Some(entries) = crate::with_app_pub(|a| menu_for(a, win, &key)) else { return };
            // The pointer now belongs to the menu: the dock lets go of its hover (it would stay
            // magnified, frozen, under the menu) and picks it up again on the next move.
            let dock_hwnd = crate::with_app_pub(|a| a.dock.as_ref().and_then(|ds| ds.wins.get(win)).map(|d| d.hwnd)).flatten();
            if let Some(h) = dock_hwnd {
                crate::with_app_pub(|a| on_msg(a, h, WM_MOUSELEAVE, WPARAM(0), LPARAM(0)));
            }
            let cmd = match at {
                Some(p) => crate::menu::show_at(hwnd, entries, p),
                None => crate::menu::show(hwnd, entries),
            };
            if let Some(h) = dock_hwnd {
                // Left the dock while the menu was open: it hides now if it auto-hides.
                let mut p = POINT::default();
                let over = unsafe { GetCursorPos(&mut p).is_ok() && WindowFromPoint(p) == h };
                if !over {
                    crate::with_app_pub(|a| on_msg(a, h, WM_MOUSELEAVE, WPARAM(0), LPARAM(0)));
                }
            }
            if crate::with_app_pub(|a| menu_cmd(a, win, &key, cmd)) == Some(true) {
                crate::settings::open_at(crate::settings::SEC_DOCK);
            }
        }
        Job::Group { win, key, at } => {
            let Some(Some(members)) = crate::with_app_pub(|a| a.dock.as_ref().and_then(|ds| ds.wins.get(win)).and_then(|d| d.slots.iter().find(|s| s.key == key)).map(|s| s.members.clone())) else { return };
            let mut e: Vec<Entry> = members.iter().enumerate().map(|(i, m)| Entry::check(100 + i as u32, m.name.clone(), !m.windows.is_empty())).collect();
            if e.is_empty() {
                e.push(Entry::note("Empty group"));
            }
            let cmd = crate::menu::show_at(hwnd, e, at);
            if let Some(m) = cmd.checked_sub(100).and_then(|c| members.get(c as usize)) {
                // An open app comes forward; a closed one opens.
                match m.windows.first() {
                    Some(h) => activate(*h),
                    None => {
                        apps::launch(&m.id);
                    }
                }
            }
        }
        Job::Stack { win, key, at } => {
            let Some(Some(path)) = crate::with_app_pub(|a| a.dock.as_ref().and_then(|ds| ds.wins.get(win)).and_then(|d| d.slots.iter().find(|s| s.key == key)).map(|s| s.icon.clone())) else { return };
            let files = stack_files(&path, 24);
            let mut e: Vec<Entry> = files.iter().enumerate().map(|(i, (n, dir))| Entry::item(100 + i as u32, if *dir { format!("{n}  ›") } else { n.clone() })).collect();
            if e.is_empty() {
                e.push(Entry::note("Empty folder"));
            }
            e.push(Entry::Sep);
            e.push(Entry::item(1, "Open in File Explorer"));
            let cmd = crate::menu::show_at(hwnd, e, at);
            let target = match cmd {
                1 => Some(path.clone()),
                c if c >= 100 => files.get((c - 100) as usize).map(|(n, _)| format!("{}\\{n}", path.trim_end_matches('\\'))),
                _ => None,
            };
            if let Some(t) = target {
                apps::launch(&t);
            }
        }
    }
}

/// A folder's newest entries (name, is folder), like a stack sorted by date modified.
fn stack_files(dir: &str, max: usize) -> Vec<(String, bool)> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut v: Vec<(std::time::SystemTime, String, bool)> = rd
        .flatten()
        .filter_map(|e| {
            let md = e.metadata().ok()?;
            let name = e.file_name().to_string_lossy().to_string();
            // Hidden and system files (desktop.ini, thumbs.db) aren't shown in a stack.
            use std::os::windows::fs::MetadataExt;
            if md.file_attributes() & 0x6 != 0 {
                return None;
            }
            Some((md.modified().unwrap_or(std::time::UNIX_EPOCH), name, md.is_dir()))
        })
        .collect();
    v.sort_by_key(|e| std::cmp::Reverse(e.0));
    v.into_iter().take(max).map(|(_, n, d)| (n, d)).collect()
}

fn on_msg(a: &mut App, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    let ds = a.dock.as_mut()?;
    let wi = ds.win_of(hwnd)?;
    let shellhook = ds.shellhook;
    let cfg = a.store.dock.clone();
    if msg == shellhook && msg != 0 {
        on_shell(a, wp.0 & 0xffff, HWND(lp.0 as *mut _));
        return Some(LRESULT(0));
    }
    if msg == WM_TIMER && wp.0 == T_RESCAN {
        unsafe {
            let _ = KillTimer(Some(hwnd), T_RESCAN);
        }
        refresh(a);
        return Some(LRESULT(0));
    }
    let ds = a.dock.as_mut()?;
    let d = &mut ds.wins[wi];
    match msg {
        WM_MOUSEMOVE => {
            if !d.tracking {
                let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                unsafe {
                    let _ = TrackMouseEvent(&mut t);
                }
                d.tracking = true;
                if cfg.magnify && cfg.mag_key != 0 {
                    unsafe { SetTimer(Some(hwnd), T_MAGKEY, MAGKEY_MS, None) };
                }
            }
            if d.hidden() && d.drag.is_none() {
                // Hidden, the edge brings it out (`edge`). Caught still sliding away: it turns back.
                let (m, c) = d.mouse(lp);
                if d.reveal.value > 0.5 && !ds.user_hidden && !d.moving && near_shelf(d, m, c, KEEP) {
                    d.tuck.peek = true;
                    stow(a);
                }
                return Some(LRESULT(0));
            }
            let (m, c) = d.mouse(lp);
            point(d, &cfg, m, c);
            d.dirty = true;
            if let Some(g) = d.drag.as_mut() {
                g.at = (m, c);
                if !g.active && ((m - g.start.0).powi(2) + (c - g.start.1).powi(2)).sqrt() > 5.0 {
                    g.active = true;
                    let k = g.key.clone();
                    if let Some(f) = d.fx.get_mut(&k) {
                        f.press.to(0.0, sp(0.15, 0.0));
                    }
                    d.label.to(0.0, sp(0.12, 0.0));
                }
                if d.drag.as_ref().is_some_and(|g| g.active) {
                    drag_move(a, wi);
                    return Some(LRESULT(0));
                }
            }
            let ds = a.dock.as_mut()?;
            let d = &mut ds.wins[wi];
            if cfg.magnify && mag_key_held(&cfg) && d.intensity.target < 0.5 && near_shelf(d, m, c, ENTER_HALO) {
                d.intensity.to(1.0, grow(&cfg));
            }
            // Hysteresis (Muelle's): the wave starts within 5 DIPs of the shelf and stays until the
            // pointer is 15 DIPs past the magnified band.
            if d.intensity.target > 0.5 && ds.focus.as_ref().is_none_or(|f| f.0 != wi) {
                match band_out(d, m, c) {
                    o if o > LEAVE_HALO => {
                        collapse(d, &cfg);
                        return Some(LRESULT(0));
                    }
                    _ => unsafe {
                        let _ = KillTimer(Some(hwnd), T_LEAVE);
                    },
                }
            }
            let hot = slot_at(d, m, c).filter(|&i| d.slots[i].icon_like()).map(|i| d.slots[i].key.clone());
            let moved = hot != d.hot;
            set_hot(d, hot.clone(), cfg.labels);
            if moved && cfg.previews && !safe() {
                let running = hot.as_ref().and_then(|k| d.slots.iter().find(|s| &s.key == k)).is_some_and(|s| !s.windows.is_empty());
                if running && ds.preview.is_some() {
                    // A panel is open: it follows the pointer from app to app at once.
                    let k = hot.unwrap_or_default();
                    show_preview(a, wi, &k);
                } else if running {
                    unsafe { SetTimer(Some(hwnd), T_PREVIEW, PREVIEW_MS, None) };
                }
            }
        }
        WM_MOUSELEAVE => {
            d.tracking = false;
            d.pinned = false;
            unsafe {
                let _ = KillTimer(Some(hwnd), T_MAGKEY);
            }
            if d.drag.is_none() && ds.focus.as_ref().is_none_or(|f| f.0 != wi) {
                collapse(d, &cfg);
                d.press = None;
            }
            d.dirty = true;
        }
        crate::edge::WM_EDGE => {
            d.tuck.peek = wp.0 != 0;
            stow(a);
        }
        WM_LBUTTONDOWN | WM_MBUTTONDOWN => {
            unsafe {
                let _ = KillTimer(Some(hwnd), T_PREVIEW);
            }
            if let Some(p) = ds.preview.take() {
                preview::close(p);
            }
            let d = &mut ds.wins[wi];
            let (m, c) = d.mouse(lp);
            if let Some(i) = slot_at(d, m, c) {
                let s = &d.slots[i];
                let k = s.key.clone();
                if s.icon_like() {
                    if let Some(f) = d.fx.get_mut(&k) {
                        f.press.to(1.0, sp(0.08, 0.0));
                    }
                    d.press = Some(k.clone());
                }
                // Pinned items (and running apps, to pin them) can be dragged.
                if msg == WM_LBUTTONDOWN && (s.item.is_some() || s.app.is_some()) {
                    let (cm, cc) = (d.lay.centre(i), d.lay.icon_base() + d.lay.t * d.lay.s[i] / 2.0);
                    d.drag = Some(Drag { key: k, item: s.item, start: (m, c), at: (m, c), grab: (m - cm, c - cc), active: false, remove_since: None });
                    unsafe {
                        SetCapture(hwnd);
                    }
                }
                d.dirty = true;
            }
        }
        WM_LBUTTONUP | WM_MBUTTONUP => {
            let (m, c) = d.mouse(lp);
            let drag = if msg == WM_LBUTTONUP { d.drag.take() } else { None };
            if drag.is_some() {
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
            if let Some(g) = drag.filter(|g| g.active) {
                d.press = None;
                drag_end(a, wi, g);
                return Some(LRESULT(0));
            }
            let Some(k) = d.press.take() else { return Some(LRESULT(0)) };
            if let Some(f) = d.fx.get_mut(&k) {
                f.press.to(0.0, sp(0.15, 0.0));
            }
            d.dirty = true;
            if slot_at(d, m, c).is_some_and(|i| d.slots[i].key == k) {
                let key = |vk: VIRTUAL_KEY| unsafe { GetKeyState(vk.0 as i32) } < 0;
                if msg == WM_MBUTTONUP && cfg.middle_click == 1 {
                    // Middle-click set to close: every window of the app gets a polite WM_CLOSE.
                    for h in d.slots.iter().find(|s| s.key == k).map(|s| s.windows.clone()).unwrap_or_default() {
                        unsafe {
                            let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
                        }
                    }
                } else {
                    click(a, wi, &k, msg == WM_MBUTTONUP || key(VK_SHIFT), key(VK_CONTROL), key(VK_MENU));
                }
            }
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xffff) as i16;
            let (m, c) = d.screen_to_axis((lp.0 & 0xffff) as i16 as i32, ((lp.0 >> 16) & 0xffff) as i16 as i32);
            if unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0 {
                // Ctrl + scroll on the dock: icon size.
                // Dock and icons together, keeping their proportion.
                let c = &mut a.store.dock;
                let (t0, icon) = (c.tile, c.icon_px());
                c.set_tile(t0 + if delta > 0 { 4.0 } else { -4.0 });
                c.icon = (icon * c.tile / t0).round().clamp(16.0, c.tile);
                a.store.save();
                sync(a);
                return Some(LRESULT(0));
            }
            let Some(s) = slot_at(d, m, c).map(|i| d.slots[i].clone()).filter(|s| !s.windows.is_empty()) else { return Some(LRESULT(0)) };
            if delta > 0 && !safe() {
                // Scroll up on an open app: its windows.
                show_preview(a, wi, &s.key);
            } else {
                // Scroll down: tuck them away.
                if let Some(p) = ds.preview.take() {
                    preview::close(p);
                }
                for h in &s.windows {
                    minimize(*h);
                }
            }
            return Some(LRESULT(0));
        }
        WM_CAPTURECHANGED => {
            // Capture lost mid-drag (another window took it): finish where it is.
            if let Some(g) = d.drag.take() {
                if g.active {
                    drag_end(a, wi, g);
                }
            }
        }
        WM_RBUTTONUP => {
            let (m, c) = d.mouse(lp);
            let key = slot_at(d, m, c).map(|i| d.slots[i].key.clone()).unwrap_or_default();
            ds.job = Some(Job::Menu { win: wi, key, at: None });
        }
        WM_TIMER => {
            unsafe {
                let _ = KillTimer(Some(hwnd), wp.0);
            }
            match wp.0 {
                T_SWITCH => switcher(a),
                T_FACE => face_tick(a, hwnd),
                T_LAUNCH => {
                    for f in d.fx.values_mut() {
                        if let Some(b) = f.bounce.as_mut().filter(|b| b.cycles == u32::MAX) {
                            b.stop();
                        }
                    }
                    d.dirty = true;
                }
                T_REMOVE => d.dirty = true, // the "Remove" label appears
                T_MAGKEY if d.tracking && cfg.magnify && cfg.mag_key != 0 => {
                    unsafe { SetTimer(Some(hwnd), T_MAGKEY, MAGKEY_MS, None) }; // until the pointer leaves
                    if mag_key_held(&cfg) != (d.intensity.target > 0.5) && d.drag.is_none() && ds.focus.as_ref().is_none_or(|f| f.0 != wi) {
                        let mut p = POINT::default();
                        let _ = unsafe { GetCursorPos(&mut p) };
                        let (m, c) = d.screen_to_axis(p.x, p.y);
                        if d.intensity.target > 0.5 {
                            collapse(d, &cfg);
                        } else if near_shelf(d, m, c, ENTER_HALO) {
                            point(d, &cfg, m, c);
                            d.intensity.to(1.0, grow(&cfg));
                        }
                        d.dirty = true;
                    }
                }
                T_TASKBAR => {
                    taskbar::hold(&cfg);
                    if cfg.taskbar_saved.is_some() {
                        unsafe { SetTimer(Some(hwnd), T_TASKBAR, TASKBAR_MS, None) };
                    }
                }
                T_MINUTE => {
                    // Also a safety net for a missed shell event: the half-minute look at the windows.
                    rescan_soon_hwnd(hwnd);
                    for d in &mut ds.wins {
                        d.dirty = true;
                    }
                    unsafe { SetTimer(Some(hwnd), T_MINUTE, 30_000, None) };
                }
                T_PREVIEW if d.drag.is_none() && d.press.is_none() => {
                    if let Some(k) = d.hot.clone() {
                        show_preview(a, wi, &k);
                    }
                }
                T_LEAVE if d.drag.is_none() && d.pointer.is_some_and(|(m, c)| band_out(d, m, c) > 0.0) => collapse(d, &cfg),
                _ => {}
            }
        }
        WM_HOTKEY if wp.0 as i32 == HOTKEY_ID => {
            let show = ds.wins.iter().all(|d| d.hidden());
            ds.user_hidden = !show;
            for d in &mut ds.wins {
                // Away at once, even from under the pointer; or out until the pointer has been on it.
                d.tuck = Tuck { peek: false, hides: true };
                d.pinned = show;
            }
            if !show {
                focus_leave(a);
            }
            stow(a);
        }
        WM_HOTKEY if wp.0 as i32 == FOCUS_HOTKEY_ID => {
            // The display under the pointer, like the Mac's ^F3.
            let mut p = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut p);
            }
            let mon = unsafe { MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST) };
            let w = ds.wins.iter().position(|d| d.mon == mon).unwrap_or(0);
            focus_enter(a, w);
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => return on_key(a, wi, wp.0 as u16).then_some(LRESULT(0)),
        WM_KILLFOCUS => {
            if ds.job.is_none() {
                focus_leave(a);
            }
        }
        WM_DPICHANGED | WM_DISPLAYCHANGE => sync(a),
        WM_SETTINGCHANGE => {
            // The work area moved (taskbar auto-hidden, moved, resized), or the wallpaper changed.
            let tk = ds.tk;
            for d in ds.wins.iter_mut().filter(|d| !d.moving) {
                place(d, &cfg, &tk);
            }
            if tk.wallpaper {
                theme::refresh_wallpaper();
            }
            rebuild(a);
        }
        WM_DOCK_DRAGOVER => drag_over(a, wi, wp.0 != 0, lp),
        uia::WM_DOCK_INVOKE => {
            let key = *unsafe { crate::sys::take::<String>(lp) };
            click(a, wi, &key, false, false, false);
        }
        uia::WM_DOCK_FOCUS => {
            let key = *unsafe { crate::sys::take::<String>(lp) };
            focus_enter(a, wi);
            if let Some(ds) = a.dock.as_mut() {
                ds.focus = Some((wi, key.clone()));
            }
            focus_show(a, wi, &key);
        }
        WM_DOCK_DROP => {
            let (files, x, y) = *unsafe { crate::sys::take::<(Vec<String>, i32, i32)>(lp) };
            drop_files(a, wi, files, x, y);
        }
        _ => return None,
    }
    Some(LRESULT(0))
}

fn set_hot(d: &mut Dock, hot: Option<String>, labels: bool) {
    if hot == d.hot {
        return;
    }
    if let Some(p) = d.press.as_ref().filter(|p| hot.as_ref() != Some(*p)) {
        if let Some(f) = d.fx.get_mut(p) {
            f.press.to(0.0, sp(0.15, 0.0));
        }
    }
    d.hot = hot;
    d.label.to(if d.hot.is_some() && labels { 1.0 } else { 0.0 }, sp(0.12, 0.0));
    d.dirty = true;
}

/// Which live tile an app gets: Calendar shows today's date, Clock (Alarms & Clock) the time.
fn live_kind(s: &Slot) -> u8 {
    let id = s.app.as_deref().unwrap_or("").to_lowercase();
    if s.kind != SlotKind::App {
        0
    } else if id == START {
        3
    } else if id.contains("windowsalarms") {
        2
    } else if id.contains("windowslive.calendar") || id.contains("calendar_") || id.ends_with(r"\calendar.exe") {
        1
    } else {
        0
    }
}

/// Show the window previews for slot `key` of window `wi` (nothing if it has no windows).
fn show_preview(a: &mut App, wi: usize, key: &str) {
    let dark = a.theme_dark() || a.high_contrast;
    let Some(d) = a.dock.as_ref().and_then(|ds| ds.wins.get(wi)) else { return };
    let Some(i) = d.slots.iter().position(|s| s.key == key) else { return };
    let r = d.slot_screen(i);
    let anchor = windows::Win32::Foundation::RECT { left: r[0] as i32, top: r[1] as i32, right: (r[0] + r[2]) as i32, bottom: (r[1] + r[3]) as i32 };
    let (wins, edge) = (d.slots[i].windows.clone(), d.edge);
    preview::show(a, key, &wins, anchor, edge, dark);
}

/// Puts the dock's window on screen, over any topmost app that came up meanwhile, or takes it off.
fn present(d: &mut Dock, on: bool) {
    d.shown = on;
    if !on {
        d.tracking = false; // a window that hides isn't told the pointer left it
    }
    if cfg!(test) {
        return; // tests drive it hidden
    }
    unsafe {
        let _ = SetWindowPos(d.hwnd, on.then_some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | if on { SWP_SHOWWINDOW } else { SWP_HIDEWINDOW | SWP_NOZORDER });
    }
}

/// Shows or hides each dock to match its display, the settings, the pointer and what it's being
/// used for. Safe to call any time: it only acts on a difference.
fn stow(a: &mut App) {
    let cfg = &a.store.dock;
    let Some(ds) = a.dock.as_mut() else { return };
    let focus = ds.focus.as_ref().map(|f| f.0);
    let open = crate::menu::is_open() || ds.preview.is_some();
    for (wi, d) in ds.wins.iter_mut().enumerate() {
        let hides = auto_hides(cfg, ds.user_hidden, d);
        let busy = d.pinned || d.drag.is_some() || d.drop_at.is_some() || focus == Some(wi) || (ds.switching && !d.full) || (open && !d.hidden());
        let out = d.tuck.out(hides, busy, d.tracking);
        if d.moving {
            continue; // changing edge: `frame` brings it back there
        }
        if out == d.hidden() {
            reveal(d, out, cfg.slide);
        } else if d.full && d.shown && !out {
            d.dirty = true; // hidden already: `frame` takes the strip away
        }
        if !d.full && !d.shown {
            present(d, true);
        }
        watch(d, cfg);
    }
}

/// How far around the dock the pointer still counts as on it, where it hides (DIPs).
const KEEP: f32 = 16.0;

/// Tells `edge` how the dock stands: which pointer moves bring it out or put it away.
fn watch(d: &Dock, cfg: &DockCfg) {
    let zone = if d.tuck.hides { flight::monitor_rect(d.mon) } else { None }.map(|screen| {
        let l = &d.lay;
        let grown = if cfg.magnify { (cfg.max - cfg.tile).max(0.0) } else { 0.0 };
        let (p, q) = (d.to_screen(l.shelf_m - KEEP, 0.0), d.to_screen(l.shelf_m + l.shelf_w + KEEP, l.gap + l.shelf_h + grown + KEEP));
        crate::edge::Zone {
            side: match d.edge {
                1 => crate::edge::Side::Left,
                2 => crate::edge::Side::Right,
                _ => crate::edge::Side::Bottom,
            },
            screen,
            keep: RECT { left: p.x.min(q.x), top: p.y.min(q.y), right: p.x.max(q.x), bottom: p.y.max(q.y) },
            // "Show delay" is asked for (and shown) only with "Always".
            wait_ms: if cfg.autohide { cfg.reveal_ms } else { crate::edge::WAIT_MS },
            out: !d.hidden(),
            full: d.full,
        }
    });
    crate::edge::watch(d.hwnd, zone);
}

fn reveal(d: &mut Dock, show: bool, slide: f32) {
    if show {
        present(d, true);
    }
    let k = slide.max(0.0);
    if k < 0.05 {
        d.reveal.snap(if show { 1.0 } else { 0.0 });
    } else {
        d.reveal.to(if show { 1.0 } else { 0.0 }, if show { sp(0.3 * k, 0.0) } else { sp(0.35 * k, 0.0) });
    }
    if !show {
        d.intensity.snap(0.0);
        d.hot = None;
        d.label.snap(0.0);
    }
    d.dirty = true;
}

fn on_shell(a: &mut App, code: usize, h: HWND) {
    match code {
        HSHELL_WINDOWDESTROYED => {
            refresh_without(a, Some(h));
            rescan_soon(a);
        }
        HSHELL_WINDOWCREATED | HSHELL_WINDOWREPLACED => {
            refresh(a);
            rescan_soon(a);
        }
        HSHELL_GETMINRECT => refresh(a),
        HSHELL_WINDOWACTIVATED | HSHELL_RUDEAPPACTIVATED => {
            refresh(a);
            // The app came to the front: it no longer needs attention.
            if let Some(ds) = a.dock.as_mut() {
                if let Some(k) = ds.key_of(h) {
                    ds.attention.remove(&k);
                    ds.wins.iter_mut().for_each(|d| d.dirty = true);
                }
            }
            foreground(a);
        }
        HSHELL_FLASH => {
            refresh(a);
            let (bounce, anim_ok) = (Bounce::attention(&a.store.dock), a.anim_ok);
            let Some(ds) = a.dock.as_mut() else { return };
            let Some(k) = ds.key_of(h) else { return };
            if unsafe { GetForegroundWindow() } == h || !ds.attention.insert(k.clone()) {
                return;
            }
            for d in ds.wins.iter_mut().filter(|d| d.slots.iter().any(|s| s.windows.contains(&h))) {
                if let (Some(b), true) = (bounce.as_ref(), anim_ok) {
                    if let Some(f) = d.fx.get_mut(&k) {
                        f.bounce = Some(Bounce { start: Instant::now(), ..*b });
                    }
                }
                d.dirty = true;
            }
        }
        _ => {}
    }
}

/// The key magnification waits for is down (or it waits for none).
fn mag_key_held(cfg: &DockCfg) -> bool {
    let vk = match cfg.mag_key {
        1 => VK_CONTROL,
        2 => VK_MENU,
        3 => VK_SHIFT,
        _ => return true,
    };
    unsafe { GetAsyncKeyState(vk.0 as i32) < 0 }
}

/// The window in front changed: in "follow" mode the dock moves to its display.
pub fn foreground(a: &mut App) {
    switcher(a);
    if a.store.dock.mode != 1 {
        return;
    }
    let Some(mon) = follow_monitor(a) else { return };
    let cfg = a.store.dock.clone();
    let Some(ds) = a.dock.as_mut() else { return };
    let tk = ds.tk;
    let Some(d) = ds.wins.first_mut() else { return };
    if d.mon == mon {
        return;
    }
    d.mon = mon;
    place(d, &cfg, &tk);
    if d.reveal.target > 0.5 {
        d.reveal.snap(0.0);
        reveal(d, true, cfg.slide); // slides in on the new display
    }
    rebuild(a);
}

// ---------------- dragging ----------------

fn drag_move(a: &mut App, wi: usize) {
    let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
    let Some(ds) = a.dock.as_mut() else { return };
    let d = &mut ds.wins[wi];
    let Some(g) = d.drag.as_mut() else { return };
    let (m, c) = g.at;
    let (item, key) = (g.item, g.key.clone());
    // Off the shelf by more than a tile (pinned items only; Ctrl keeps it): hold to remove.
    let away = c > d.lay.gap + d.lay.shelf_h + d.lay.t && item.is_some() && !ctrl;
    match (away, g.remove_since.is_some()) {
        (true, false) => {
            g.remove_since = Some(Instant::now());
            unsafe { SetTimer(Some(d.hwnd), T_REMOVE, (REMOVE_HOLD * 1000.0) as u32 + 20, None) };
        }
        (false, true) => g.remove_since = None,
        _ => {}
    }
    let Some(id) = item else { return };
    // Neighbours make room: the tile moves in the row as the pointer passes their centres.
    let others = pinned(d, Some(id));
    let (k, _) = insert_at(d, &others, m);
    let ids: Vec<u32> = others.iter().map(|o| o.1).collect();
    if reorder(&mut a.store.dock.items, id, &ids, k) {
        rebuild(a);
        if let Some(f) = a.dock.as_mut().and_then(|ds| ds.wins[wi].fx.get_mut(&key)) {
            f.shift.snap(0.0); // it's drawn at the pointer, not in the row
        }
    }
}

fn drag_end(a: &mut App, wi: usize, g: Drag) {
    let anim_ok = a.anim_ok;
    let Some(ds) = a.dock.as_mut() else { return };
    let d = &mut ds.wins[wi];
    let ghost = d.lay.ghost;
    let remove = g.remove_since.is_some_and(|t| t.elapsed().as_secs_f32() >= REMOVE_HOLD) && g.at.1 > d.lay.gap + d.lay.shelf_h + d.lay.t;
    let (gm, gc) = (g.at.0 - g.grab.0, g.at.1 - g.grab.1);
    if remove {
        if let Some(id) = g.item {
            if anim_ok {
                let r = d.rect(gm, gc, 0.0, 0.0);
                d.poofs.push(Poof { start: Instant::now(), x: r[0], y: r[1], size: d.lay.t });
            }
            if let Some(f) = d.fx.get_mut(&g.key) {
                f.gone = true;
            }
            a.store.dock.items.retain(|i| i.id != id);
        }
    } else if g.item.is_none() {
        // A running app dragged into the pinned part of the row: pin it there.
        let others = pinned(d, None);
        let sep = d.slots.iter().position(|s| s.key == "sep").map_or(f32::MAX, |i| d.lay.centre(i));
        if gm < sep {
            let (k, _) = insert_at(d, &others, gm);
            let at = others.get(k).and_then(|o| a.store.dock.items.iter().position(|i| i.id == o.1)).unwrap_or_else(|| others.last().and_then(|o| a.store.dock.items.iter().position(|i| i.id == o.1)).map_or(a.store.dock.items.len(), |p| p + 1));
            let slot = d.slots.iter().find(|s| s.key == g.key).cloned();
            if let Some(id) = slot.and_then(|s| pin_id(a, &s)) {
                let new = a.store.dock.add(at, DockKind::App { app: id });
                if let Some(d) = a.dock.as_mut().map(|ds| &mut ds.wins[wi]) {
                    d.settle = Some((format!("i{new}"), gm, gc));
                }
            }
        }
    } else if let Some(d) = a.dock.as_mut().map(|ds| &mut ds.wins[wi]) {
        d.settle = Some((g.key.clone(), gm, gc));
    }
    let _ = ghost;
    if let Some(d) = a.dock.as_mut().map(|ds| &mut ds.wins[wi]) {
        d.dirty = true;
    }
    a.store.save();
    rebuild(a);
}

/// What to pin for a slot: the app's Apps-folder id when it has one (what Start launches).
fn pin_id(a: &App, s: &Slot) -> Option<String> {
    let w = s.windows.first().and_then(|h| apps::window_app(*h));
    w.and_then(|w| a.apps.iter().find(|e| apps::matches(&e.id, &w)).map(|e| e.id.clone())).or_else(|| s.app.clone())
}

// ---------------- files dragged in from other apps ----------------

/// Where a file drag over the dock would land: a tile that takes files, or a gap in the row.
fn drop_spot(d: &Dock, m: f32, c: f32) -> (Option<usize>, usize, f32) {
    let target = slot_at(d, m, c).filter(|&i| d.slots[i].takes_files() && (m - d.lay.centre(i)).abs() < d.lay.w[i] * 0.32);
    let others = pinned(d, None);
    let (k, at) = insert_at(d, &others, m);
    (target, k, at)
}

fn drag_over(a: &mut App, wi: usize, over: bool, lp: LPARAM) {
    let cfg = a.store.dock.clone();
    let Some(ds) = a.dock.as_mut() else { return };
    let d = &mut ds.wins[wi];
    if !over {
        d.drop_at = None;
        d.drop_target = None;
        d.drop_marker = None;
        if !d.tracking {
            d.intensity.to(0.0, shrink(&cfg));
            set_hot(d, None, cfg.labels);
        }
        d.dirty = true;
        return;
    }
    let (x, y) = ((lp.0 & 0xffff) as i16 as i32, ((lp.0 >> 16) & 0xffff) as i16 as i32);
    let (m, c) = d.screen_to_axis(x, y);
    let hidden = d.hidden();
    d.drop_at = Some((m, c));
    point(d, &cfg, m, c);
    if cfg.magnify {
        d.intensity.to(1.0, grow(&cfg));
    }
    let (target, _, at) = drop_spot(d, m, c);
    d.drop_target = target;
    d.drop_marker = if target.is_none() { Some(at) } else { None };
    let hot = target.map(|i| d.slots[i].key.clone());
    set_hot(d, hot, cfg.labels);
    d.dirty = true;
    if hidden {
        stow(a); // dragging a file to the edge shows the dock
    }
}

/// Files dropped on the dock: onto an app (open with it), a folder (move there; Ctrl copies),
/// the Recycle Bin (recycle), or between tiles (add them to the dock).
fn drop_files(a: &mut App, wi: usize, files: Vec<String>, x: i32, y: i32) {
    let Some(ds) = a.dock.as_mut() else { return };
    let d = &mut ds.wins[wi];
    let (m, c) = d.screen_to_axis(x, y);
    let (target, k, _) = drop_spot(d, m, c);
    d.drop_at = None;
    d.drop_target = None;
    d.drop_marker = None;
    d.dirty = true;
    if let Some(s) = target.map(|i| d.slots[i].clone()) {
        match s.kind {
            SlotKind::App => {
                if let Some(app) = s.app {
                    apps::open_with(app, files);
                }
            }
            SlotKind::Folder => {
                let copy = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
                let to = s.icon.clone();
                std::thread::spawn(move || {
                    crate::sys::com_mta();
                    crate::sys::move_files(&files, &to, copy);
                });
            }
            SlotKind::Bin => {
                std::thread::spawn(move || {
                    for f in &files {
                        crate::sys::recycle(f);
                    }
                    // The bin's icon may have changed (empty → full).
                    crate::sys::post_raw(WM_DOCK_REFRESH, 0, 0);
                });
            }
            _ => {}
        }
        return;
    }
    let others = pinned(d, None);
    let mut at = others.get(k).and_then(|o| a.store.dock.items.iter().position(|i| i.id == o.1)).unwrap_or_else(|| others.last().and_then(|o| a.store.dock.items.iter().position(|i| i.id == o.1)).map_or(a.store.dock.items.len(), |p| p + 1));
    for f in files {
        let lower = f.to_lowercase();
        let kind = if let Some(id) = apps_folder_id(&f) {
            DockKind::App { app: id }
        } else if lower.ends_with(".exe") {
            DockKind::App { app: f.clone() }
        } else if lower.ends_with(".lnk") {
            apps::link_app(&f).map_or(DockKind::File { path: f.clone() }, |app| DockKind::App { app })
        } else {
            DockKind::File { path: f.clone() }
        };
        if a.store.dock.items.iter().any(|i| i.kind == kind) {
            continue;
        }
        a.store.dock.add(at, kind);
        at += 1;
    }
    a.store.save();
    rebuild(a);
}

/// An app dragged from Start (an item of the shell's Apps folder): its AppUserModelID.
fn apps_folder_id(parsing: &str) -> Option<String> {
    let l = parsing.to_ascii_lowercase();
    ["::{4234d49b-0245-4df3-b780-3893943456e1}\\", "shell:appsfolder\\"].iter().find(|p| l.starts_with(*p)).map(|p| parsing[p.len()..].to_string()).filter(|id| !id.is_empty())
}

/// Posted (to the notch window, which forwards here) when a worker changed something the dock shows.
pub const WM_DOCK_REFRESH: u32 = WM_APP + 92;

/// The notch window got WM_DOCK_REFRESH.
/// One more look at the windows in a moment (see `T_RESCAN`); repeated events push it back.
fn rescan_soon(a: &App) {
    if let Some(d) = a.dock.as_ref().and_then(|ds| ds.wins.first()) {
        rescan_soon_hwnd(d.hwnd);
    }
}

fn rescan_soon_hwnd(hwnd: HWND) {
    unsafe { SetTimer(Some(hwnd), T_RESCAN, 400, None) };
}

pub fn refresh_now(a: &mut App) {
    refresh(a);
}

// ---------------- keyboard ----------------

fn focus_enter(a: &mut App, wi: usize) {
    let Some(ds) = a.dock.as_mut() else { return };
    ds.user_hidden = false;
    let Some(d) = ds.wins.get_mut(wi) else { return };
    let Some(key) = d.hot.clone().or_else(|| d.slots.iter().find(|s| s.icon_like() && !s.leaving).map(|s| s.key.clone())) else { return };
    unsafe {
        let ex = GetWindowLongW(d.hwnd, GWL_EXSTYLE) as u32;
        SetWindowLongW(d.hwnd, GWL_EXSTYLE, (ex & !WS_EX_NOACTIVATE.0) as i32);
        let _ = SetForegroundWindow(d.hwnd);
        let _ = SetFocus(Some(d.hwnd));
    }
    ds.focus = Some((wi, key.clone()));
    stow(a);
    focus_show(a, wi, &key);
}

/// Point the wave and the label at the focused tile.
fn focus_show(a: &mut App, wi: usize, key: &str) {
    point_at(a, wi, key);
    uia::focus_changed(a, wi, key);
}

/// The wave and the label on tile `key`, as if the pointer rested on it.
fn point_at(a: &mut App, wi: usize, key: &str) {
    let cfg = a.store.dock.clone();
    let Some(d) = a.dock.as_mut().and_then(|ds| ds.wins.get_mut(wi)) else { return };
    if let Some(i) = d.slots.iter().position(|s| s.key == key) {
        if i < d.lay.x.len() {
            let (m, c) = (d.lay.centre(i), d.lay.icon_base() + d.lay.t / 2.0);
            point(d, &cfg, m, c);
        }
    }
    if cfg.magnify {
        d.intensity.to(1.0, grow(&cfg));
    }
    d.hot = Some(key.to_string());
    d.label.to(1.0, sp(0.12, 0.0));
    d.dirty = true;
}

pub fn focus_leave(a: &mut App) {
    let cfg = a.store.dock.clone();
    let Some(ds) = a.dock.as_mut() else { return };
    let Some((wi, _)) = ds.focus.take() else { return };
    let Some(d) = ds.wins.get_mut(wi) else { return };
    unsafe {
        let ex = GetWindowLongW(d.hwnd, GWL_EXSTYLE) as u32;
        SetWindowLongW(d.hwnd, GWL_EXSTYLE, (ex | WS_EX_NOACTIVATE.0) as i32);
    }
    if !d.tracking {
        d.intensity.to(0.0, shrink(&cfg));
        d.hot = None;
        d.label.to(0.0, sp(0.12, 0.0));
    }
    d.dirty = true;
}

/// Keyboard focus mode: arrows move along the dock (the wave follows), Enter / Space opens,
/// the arrow away from the edge or the menu key opens the menu, Esc leaves.
fn on_key(a: &mut App, wi: usize, vk: u16) -> bool {
    let Some(ds) = a.dock.as_mut() else { return false };
    let Some((fw, key)) = ds.focus.clone() else { return false };
    if fw != wi {
        return false;
    }
    let d = &ds.wins[wi];
    let edge = d.edge;
    let icons: Vec<&Slot> = d.slots.iter().filter(|s| s.icon_like() && !s.leaving).collect();
    let at = icons.iter().position(|s| s.key == key).unwrap_or(0);
    let (prev, next, menu) = match edge {
        1 => (VK_UP, VK_DOWN, VK_RIGHT),
        2 => (VK_UP, VK_DOWN, VK_LEFT),
        _ => (VK_LEFT, VK_RIGHT, VK_UP),
    };
    let vk = VIRTUAL_KEY(vk);
    let to = match vk {
        v if v == prev => Some(at.saturating_sub(1)),
        v if v == next => Some((at + 1).min(icons.len().saturating_sub(1))),
        VK_HOME => Some(0),
        VK_END => Some(icons.len().saturating_sub(1)),
        _ => None,
    };
    if let Some(n) = to {
        if let Some(k) = icons.get(n).map(|s| s.key.clone()) {
            ds.focus = Some((wi, k.clone()));
            focus_show(a, wi, &k);
        }
        return true;
    }
    match vk {
        VK_RETURN | VK_SPACE => {
            let key2 = |v: VIRTUAL_KEY| unsafe { GetKeyState(v.0 as i32) } < 0;
            click(a, wi, &key, key2(VK_SHIFT), key2(VK_CONTROL), false);
            true
        }
        v if v == menu || v == VK_APPS => {
            let at = d.slots.iter().position(|s| s.key == key).map(|i| d.slot_screen(i)).map(|r| POINT { x: (r[0] + r[2] / 2.0) as i32, y: r[1] as i32 });
            ds.job = Some(Job::Menu { win: wi, key, at });
            true
        }
        VK_ESCAPE => {
            focus_leave(a);
            true
        }
        _ => false,
    }
}

// ---------------- actions ----------------

/// `new`: start another instance (Shift / middle click). `locate`: show the program in Explorer
/// (Ctrl). `others`: minimize every other app (Alt).
pub fn click(a: &mut App, wi: usize, key: &str, new: bool, locate: bool, others: bool) {
    let (bounce, anim_ok, front_click) = (Bounce::launch(&a.store.dock), a.anim_ok, a.store.dock.front_click);
    let Some(ds) = a.dock.as_mut() else { return };
    let Some(d) = ds.wins.get_mut(wi) else { return };
    let Some(i) = d.slots.iter().position(|s| s.key == key) else { return };
    let s = d.slots[i].clone();
    match s.kind {
        SlotKind::File | SlotKind::Bin => {
            if locate && s.kind == SlotKind::File {
                crate::sys::reveal(&s.icon);
            } else {
                apps::launch(&s.icon);
            }
            return;
        }
        SlotKind::Folder => {
            if locate || new {
                apps::launch(&s.icon);
            } else {
                // A stack: the folder's newest files in a menu above the tile.
                let r = d.slot_screen(i);
                let at = POINT { x: (r[0] + r[2] / 2.0) as i32, y: r[1] as i32 };
                ds.job = Some(Job::Stack { win: wi, key: key.to_string(), at });
            }
            return;
        }
        SlotKind::Group => {
            // The apps inside, in a menu above the tile.
            let r = d.slot_screen(i);
            ds.job = Some(Job::Group { win: wi, key: key.to_string(), at: POINT { x: (r[0] + r[2] / 2.0) as i32, y: r[1] as i32 } });
            return;
        }
        SlotKind::Separator | SlotKind::Spacer(_) => return,
        SlotKind::Window => {
            // Flies back out of its thumbnail.
            if let Some(h) = s.windows.first() {
                activate(*h);
            }
            return;
        }
        SlotKind::App => {}
    }
    let Some(app) = s.app.clone() else { return };
    if app == START {
        open_start(ds.wins[wi].mon);
        return;
    }
    if locate {
        let exe = s.windows.first().and_then(|h| crate::sys::window_exe(*h)).or_else(|| apps::app_exe(&app));
        if let Some(p) = exe {
            crate::sys::reveal(&p);
        }
        return;
    }
    if let (true, Some(w)) = (s.windows.is_empty() && !new, ds.running.iter().find(|w| apps::matches(&app, w))) {
        activate(w.hwnd); // open on another display: that window, not a second copy
        return;
    }
    if s.windows.is_empty() || new {
        // A running app that isn't pinned is known by its program or AUMID; either launches it.
        let launched = apps::launch(&app);
        if let (true, Some(b), true) = (launched, bounce, anim_ok) {
            let d = &mut ds.wins[wi];
            if let Some(f) = d.fx.get_mut(key) {
                f.bounce = Some(Bounce { start: Instant::now(), ..b });
            }
            d.dirty = true;
            unsafe { SetTimer(Some(d.hwnd), T_LAUNCH, LAUNCH_MS, None) };
        }
        return;
    }
    let fg = front_window();
    if s.windows.contains(&fg) && !others {
        match front_click {
            0 => minimize(fg),
            2 => activate(*s.windows.last().unwrap_or(&fg)),
            _ => {}
        }
        return;
    }
    activate(s.windows[0]);
    if others {
        for o in ds.wins[wi].slots.iter().filter(|o| o.key != s.key) {
            for h in &o.windows {
                minimize(*h);
            }
        }
    }
}

/// The app window in front, as the user sees it: the foreground window's top-level owner (a dialog
/// counts as its app's window); if Piko itself or nothing has the foreground (a menu just closed),
/// the topmost app window on screen.
fn front_window() -> HWND {
    use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, GetTopWindow, GA_ROOTOWNER, GW_HWNDNEXT};
    unsafe {
        let fg = GetForegroundWindow();
        let root = GetAncestor(fg, GA_ROOTOWNER);
        let mut pid = 0u32;
        GetWindowThreadProcessId(root, Some(&mut pid));
        if !root.is_invalid() && pid != 0 && pid != std::process::id() {
            return root;
        }
        let mut h = GetTopWindow(None).unwrap_or_default();
        while !h.is_invalid() {
            if apps::is_app_window(h) && !IsIconic(h).as_bool() {
                return h;
            }
            h = GetWindow(h, GW_HWNDNEXT).unwrap_or_default();
        }
        fg
    }
}

/// Opens the Start menu the way the taskbar's own button does: a message to the taskbar window,
/// no simulated key press.
/// Opens Start on display `mon`: through that display's taskbar if Windows shows one there, and
/// `place_start` moves it there otherwise.
pub fn open_start(mon: HMONITOR) {
    START_MON.set(Some((mon.0 as isize, Instant::now())));
    unsafe {
        let mut tray = FindWindowW(w!("Shell_TrayWnd"), None).ok();
        let mut next = None;
        while let Ok(t) = FindWindowExW(None, next, w!("Shell_SecondaryTrayWnd"), None) {
            if MonitorFromWindow(t, MONITOR_DEFAULTTONEAREST) == mon {
                tray = Some(t);
            }
            next = Some(t);
        }
        if let Some(t) = tray {
            // Sent: a posted one is ignored unless Explorer's taskbar has the input.
            let _ = SendMessageTimeoutW(t, WM_SYSCOMMAND, WPARAM(SC_TASKLIST as usize), LPARAM(0), SMTO_ABORTIFHUNG, 500, None);
        }
    }
}

thread_local! {
    /// The display Start was last opened for from a dock, and when.
    static START_MON: std::cell::Cell<Option<(isize, Instant)>> = const { std::cell::Cell::new(None) };
    static START_HOOK: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}

/// Space between Start and the dock's shelf (DIPs), on top of Start's own margin.
const START_GAP: f32 = 12.0;

/// Start and Search (shown when typing in Start) open just above the taskbar, which the dock
/// replaces: once Windows shows them, they are moved up to sit just above the dock's shelf, on
/// the display Start was opened for from a dock (else where it opened).
unsafe extern "system" fn start_event(_: HWINEVENTHOOK, _: u32, hwnd: HWND, id_object: i32, _: i32, _: u32, _: u32) {
    if id_object != OBJID_WINDOW.0 {
        return;
    }
    if let Some(start) = is_start(hwnd) {
        crate::with_app_pub(|a| place_start(a, hwnd, start));
    }
}

/// Start (`true`) or Search (`false`), if `h` is either.
fn is_start(h: HWND) -> Option<bool> {
    if crate::edge::class_of(h) != "Windows.UI.Core.CoreWindow" {
        return None;
    }
    let mut title = [0u16; 16];
    let n = unsafe { GetWindowTextW(h, &mut title) } as usize;
    match String::from_utf16_lossy(&title[..n]).as_str() {
        "Start" => Some(true),
        "Search" => Some(false),
        _ => None,
    }
}

fn place_start(a: &mut App, h: HWND, start: bool) {
    let Some(ds) = a.dock.as_ref() else { return };
    let mut r = RECT::default();
    if unsafe { GetWindowRect(h, &mut r) }.is_err() {
        return;
    }
    let here = unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) };
    let asked = START_MON.get().filter(|(_, at)| at.elapsed() < std::time::Duration::from_secs(2)).map(|(m, _)| HMONITOR(m as *mut _));
    let mon = if start { asked.unwrap_or(here) } else { here };
    let Some(d) = ds.wins.iter().find(|d| d.mon == mon && d.edge == 0) else { return };
    let Some(m) = flight::monitor_rect(mon) else { return };
    // Where the shelf rests, also while the dock is hidden (auto-hide, an app filling the
    // screen): it shows again as Start comes to the front.
    let top = d.shelf_screen().top;
    // Start's window reaches down to the work area's bottom, its panel a margin above that: its
    // bottom a little above the shelf's top leaves a clear gap between them.
    let bottom = top - (START_GAP * d.scale).round() as i32;
    let (w, h_) = if mon == here { (r.right - r.left, r.bottom - r.top) } else { (m.right - m.left, bottom - m.top) };
    // Centered on the display: Start's panel sits in the middle of its (full-width) window.
    let x = m.left + ((m.right - m.left) - w) / 2;
    let y = bottom - h_;
    if (x, y, w, h_) != (r.left, r.top, r.right - r.left, r.bottom - r.top) {
        unsafe {
            let _ = SetWindowPos(h, None, x, y, w, h_, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}

/// Watches for Start and Search showing (`start_event`), while the dock is on.
fn start_hook(on: bool) {
    let h = START_HOOK.get();
    if on && h == 0 {
        let hook = unsafe { SetWinEventHook(EVENT_OBJECT_UNCLOAKED, EVENT_OBJECT_UNCLOAKED, None, Some(start_event), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS) };
        START_HOOK.set(hook.0 as isize);
    } else if !on && h != 0 {
        unsafe {
            let _ = UnhookWinEvent(HWINEVENTHOOK(h as *mut _));
        }
        START_HOOK.set(0);
    }
}

/// Ends the processes behind `windows`, like Task Manager's End task: for an app that no longer
/// answers. A Store app's window belongs to the shared frame host: its own process is the one
/// behind the window inside it. Never the shared hosts themselves, and never Piko
/// (`sys::end_processes`).
pub fn end_task(windows: &[HWND]) {
    unsafe extern "system" fn inner(c: HWND, lp: LPARAM) -> windows::core::BOOL {
        let (host, found) = unsafe { &mut *(lp.0 as *mut (u32, u32)) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(c, Some(&mut pid)) };
        if pid != 0 && pid != *host {
            *found = pid;
            return false.into();
        }
        true.into()
    }
    let mut pids = HashSet::new();
    for h in windows {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(*h, Some(&mut pid)) };
        if crate::sys::window_exe(*h).is_some_and(|e| shared_host(&e)) {
            let mut seek = (pid, 0u32);
            unsafe {
                let _ = EnumChildWindows(Some(*h), Some(inner), LPARAM(&mut seek as *mut _ as isize));
            }
            pid = seek.1;
        }
        if pid != 0 {
            pids.insert(pid);
        }
    }
    crate::sys::end_processes(&pids.into_iter().collect::<Vec<_>>());
}

fn shared_host(exe: &str) -> bool {
    let name = exe.rsplit(['\\', '/']).next().unwrap_or(exe).to_ascii_lowercase();
    matches!(name.as_str(), "applicationframehost.exe" | "explorer.exe" | "dwm.exe" | "csrss.exe" | "svchost.exe")
}

fn minimize(h: HWND) {
    unsafe {
        let _ = ShowWindow(h, SW_MINIMIZE);
    }
}

/// Brings a window forward. A minimized one flies out of the dock if it flew in (`restore_start`,
/// posted: callers hold the App); otherwise it gets Windows' own restore animation back first.
fn activate(h: HWND) {
    unsafe {
        if apps::on_other_desktop(h) {
            // Shown from another desktop ("windows on other desktops"): Windows switches there.
            SwitchToThisWindow(h, true);
            return;
        }
        if IsIconic(h).as_bool() {
            if flight::has_snapshot(h) {
                crate::sys::post_raw(WM_DOCK_RESTORE, h.0 as usize, 0);
                return;
            }
            flight::uncalm(h);
            let _ = ShowWindow(h, SW_RESTORE);
        }
        let _ = SetForegroundWindow(h);
    }
}

/// Restores and fronts a window as the genie lands (its transitions stay off: the genie was its
/// animation).
fn bring(h: HWND) {
    unsafe {
        let _ = ShowWindow(h, SW_RESTORE);
        let _ = SetForegroundWindow(h);
    }
}

// ---------------- genie ----------------

/// A window started minimizing (notch window; `wp` = its handle). Normally handled at once, inside
/// the event hook; this is the fallback when the App was busy.
pub const WM_DOCK_MIN: u32 = WM_APP + 97;
/// Fly a minimized window back out of the dock (notch window; `wp` = its handle).
pub const WM_DOCK_RESTORE: u32 = WM_APP + 98;

/// The genie flies windows into and out of the dock: on, and animations allowed (Windows'
/// animation effects, Piko's motion, the dock's Instant profile and Safe Mode all turn it off).
fn genie_on(a: &App) -> bool {
    let c = &a.store.dock;
    c.on && c.genie && c.motion != 4 && a.anim_ok && !safe()
}

fn genie_seconds(a: &App) -> f32 {
    let c = &a.store.dock;
    flight::seconds(c.genie_speed, c.motion, c.motion_speed)
}

/// Where window `h` lives on the dock — its app's icon, at the window's proportions — and where a
/// flight to it is shown: the dock on the window's own display if that one shows the app, else
/// the first that does; the overlay spans both displays.
fn genie_target(a: &mut App, h: HWND, window: RECT, aspect: f32) -> Option<(RECT, flight::Place)> {
    use windows::Win32::Graphics::Gdi::MonitorFromRect;
    let (cfg, anim_ok) = (a.store.dock.clone(), a.anim_ok);
    let ds = a.dock.as_mut()?;
    let tk = ds.tk;
    let mon = unsafe { MonitorFromRect(&window, MONITOR_DEFAULTTONEAREST) };
    // Its own tile with "show minimized windows", else its app's.
    let has = |d: &Dock| {
        let own = d.slots.iter().position(|s| s.kind == SlotKind::Window && !s.leaving && s.windows.contains(&h));
        own.map(|i| (i, true)).or_else(|| d.slots.iter().position(|s| s.kind != SlotKind::Window && !s.leaving && s.windows.contains(&h)).map(|i| (i, false)))
    };
    let wi = (0..ds.wins.len()).filter(|wi| ds.wins[*wi].mon == mon).chain(0..ds.wins.len()).find(|wi| has(&ds.wins[*wi]).is_some())?;
    let d = &mut ds.wins[wi];
    let (i, own) = has(d)?;
    if !unsafe { IsWindowVisible(d.hwnd) }.as_bool() {
        return None;
    }
    // A tile still growing in (the window has only just minimized): where it will rest.
    let r = if own && (i >= d.lay.x.len() || d.fx_appear(&d.slots[i].key) < 0.9) { landing(d, &cfg, &tk, anim_ok, i) } else { d.slot_screen(i) };
    let slot = flight::fit(r, aspect);
    let screen = flight::union(flight::monitor_rect(d.mon)?, flight::monitor_rect(mon)?);
    Some((slot, flight::Place { screen, edge: d.edge, behind: d.hwnd, scale: cfg.min_effect == 1 }))
}

/// Where tile `i` will rest once the row has settled (screen pixels): the layout with every tile
/// that is growing in (its separator too) at full size.
fn landing(d: &mut Dock, cfg: &DockCfg, tk: &theme::Tokens, anim_ok: bool, i: usize) -> [f32; 4] {
    let growing: Vec<(String, f32)> = d.slots.iter().filter(|s| !s.leaving).filter_map(|s| d.fx.get(&s.key).map(|f| (s.key.clone(), f.appear.value))).collect();
    for (k, _) in &growing {
        if let Some(f) = d.fx.get_mut(k) {
            f.appear.value = 1.0;
        }
    }
    let l = layout(d, cfg, tk, anim_ok);
    for (k, v) in growing {
        if let Some(f) = d.fx.get_mut(&k) {
            f.appear.value = v;
        }
    }
    d.slot_screen_in(&l, i)
}

/// A window has started minimizing: its stand-in goes up at once and it flies into its icon.
pub fn minimize_start(a: &mut App, h: HWND) {
    fly_minimized(a, h);
    flight::minimizing_done();
}

fn fly_minimized(a: &mut App, h: HWND) {
    // One genie at a time: Win+D minimizes everything at once (a screen copy each).
    if !genie_on(a) || !flight::flies(h) || a.dock.as_ref().is_none_or(|ds| !ds.flights.is_empty()) {
        return;
    }
    let Some((from, frame)) = flight::rect_before_minimize(h) else { return };
    if a.store.dock.show_minimized {
        // Its own tile goes up now, so the genie flies into it rather than into the app's icon.
        refresh(a);
    }
    let aspect = (frame.right - frame.left) as f32 / (frame.bottom - frame.top).max(1) as f32;
    let Some((slot, place)) = genie_target(a, h, frame, aspect) else { return };
    let seconds = genie_seconds(a);
    if let (Some(f), Some(ds)) = (flight::Flight::minimize(h, from, frame, slot, place, seconds), a.dock.as_mut()) {
        ds.flights.push(f);
    }
}

/// Flies a minimized window out of its icon, restoring it when it lands; without a usable copy it
/// is restored at once with Windows' own animation.
pub fn restore_start(a: &mut App, h: HWND) {
    let flown = (|| {
        let snap = flight::snapshot_for_restore(h)?;
        if !genie_on(a) || a.dock.as_ref()?.flights.iter().any(|f| f.hwnd == h) || !unsafe { IsIconic(h) }.as_bool() {
            return None;
        }
        let (slot, place) = genie_target(a, h, snap.window(), snap.aspect())?;
        let f = flight::Flight::restore(h, snap, slot, place, genie_seconds(a))?;
        a.dock.as_mut()?.flights.push(f);
        Some(())
    })();
    if flown.is_none() {
        flight::uncalm(h);
        bring(h);
    }
}

/// Copies the window in front for its close animation, then again in a while (only if the user
/// did something meanwhile; see `flight::face`).
fn face_tick(a: &mut App, hwnd: HWND) {
    if genie_on(a) {
        flight::face(unsafe { GetForegroundWindow() }, false);
        unsafe { SetTimer(Some(hwnd), T_FACE, FACE_EVERY_MS, None) };
    }
}

/// A window of the app in front was hidden: closed, most likely. Piko plays its close animation
/// (it is calmed, so Windows doesn't), under the dock on its display.
fn window_hidden(a: &mut App, h: HWND) {
    let anim = genie_on(a);
    let c = &a.store.dock;
    // Windows' own close takes ~0.2 s; the motion speed re-times it like every dock animation.
    let seconds = (0.2 / c.motion_speed.max(0.25)).clamp(0.08, 0.6);
    let Some(ds) = a.dock.as_mut() else {
        flight::uncalm(h);
        return;
    };
    if ds.flights.iter().any(|f| f.hwnd == h) {
        return;
    }
    if let Some(c) = flight::closed(h, seconds).filter(|_| anim) {
        ds.closings.push(c);
    }
}

/// An app's taskbar progress bar changed: the docks redraw.
pub fn progress_changed(a: &mut App) {
    taskband::painted();
    if let Some(ds) = a.dock.as_mut() {
        ds.wins.iter_mut().for_each(|d| d.dirty = true);
    }
}

/// Advances the genie. The compositor flies the strips; only the ends are handled here.
fn step_flights(a: &mut App) {
    let Some(ds) = a.dock.as_mut() else { return };
    let now = Instant::now();
    ds.closings.retain(|c| c.step(now));
    if ds.flights.is_empty() {
        return;
    }
    let now = Instant::now();
    let fg = unsafe { GetForegroundWindow() };
    // Alt+Tab can briefly leave no window in front: a pending restore must not fight it.
    let switching = unsafe { GetAsyncKeyState(VK_MENU.0 as i32) < 0 && GetAsyncKeyState(VK_TAB.0 as i32) < 0 };
    let mut restore = Vec::new();
    ds.flights.retain_mut(|f| {
        if switching || !f.is_current(fg) {
            return false;
        }
        let going = f.step(now);
        if f.take_restore(!going) {
            restore.push(f.hwnd);
        }
        if !going {
            f.keep_snapshot();
        }
        going
    });
    if ds.flights.is_empty() {
        // Minimized-window tiles hidden during the flight show again.
        ds.wins.iter_mut().for_each(|d| d.dirty = true);
    }
    for h in restore {
        bring(h);
    }
}

// Context-menu ids.
const M_NEW: u32 = 1;
const M_PIN: u32 = 2;
const M_LOCATION: u32 = 3;
const M_CLOSE: u32 = 4;
const M_ADD_SEP: u32 = 5;
const M_ADD_SPACE: u32 = 6;
const M_REMOVE: u32 = 7;
const M_OFF: u32 = 8;
const M_SETTINGS: u32 = 9;
const M_ADD_BIN: u32 = 10;
const M_EMPTY_BIN: u32 = 11;
const M_LEFT: u32 = 12;
const M_RIGHT: u32 = 13;
const M_GROUP_NEW: u32 = 16;
const M_UNGROUP: u32 = 17;
const M_END_TASK: u32 = 19;
const M_ADD_START: u32 = 20;
/// "All apps" on a page of "Add apps".
const M_APPS_BACK: u32 = 22;
const M_ADD_APPS: u32 = 21;
/// The Start button tile's app id: a drawn tile that opens the Start menu.
pub const START: &str = "piko:start";
/// "Add to group n" entries.
const M_GROUP: u32 = 300;
const M_WINDOW: u32 = 100;
/// The app's own jump list entries (`Docks::jump`).
const M_JUMP: u32 = 500;

fn window_title(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetWindowTextW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// An app's jump list: by its ids (the dock item's, its windows' AppUserModelIDs), else its program.
fn jump_list(ds: &Docks, s: &Slot) -> Vec<jumplist::Task> {
    let mut ids: Vec<String> = s.app.iter().cloned().collect();
    let mut exe = None;
    for w in ds.running.iter().filter(|w| s.windows.contains(&w.hwnd)) {
        if let Some(id) = w.aumid.as_ref().filter(|id| !ids.contains(id)) {
            ids.push(id.clone());
        }
        exe.get_or_insert_with(|| w.exe.clone());
    }
    let exe = exe.or_else(|| s.app.as_deref().and_then(apps::app_exe));
    jumplist::for_app(&ids, exe.as_deref())
}

/// Segoe Fluent Icons for the dock's menu beyond the shared set: a window (Task View), End task
/// (a blocked sign), a separator (a bar) and a spacer (an empty square).
const WINDOW_GLYPH: char = '\u{E7C4}';
const END_GLYPH: char = '\u{E733}';
const SEPARATOR_GLYPH: char = '\u{E76F}';
const SPACER_GLYPH: char = '\u{E739}';

fn menu_for(a: &mut App, wi: usize, key: &str) -> Vec<Entry> {
    let has_bin = a.store.dock.items.iter().any(|i| i.kind == DockKind::RecycleBin);
    let Some(ds) = a.dock.as_ref() else { return Vec::new() };
    let Some(d) = ds.wins.get(wi) else { return Vec::new() };
    use crate::theme::ic;
    let mut e = Vec::new();
    let mut jump = Vec::new();
    if let Some(s) = d.slots.iter().find(|s| s.key == key) {
        // On top: what the menu is about, with its icon.
        let image = a.thumbs.get(&icon_key(&s.icon)).filter(|_| s.live == 0).map(|i| crate::gfx::Image::new(i.w, i.h, i.px.clone()));
        let sub = match s.kind {
            SlotKind::App if s.windows.len() > 1 => format!("{} windows open", s.windows.len()),
            SlotKind::App if !s.windows.is_empty() => "Open".to_string(),
            SlotKind::App if s.app.as_deref() == Some(START) => "Windows".to_string(),
            SlotKind::App => "Not open".to_string(),
            SlotKind::Folder => "Folder".to_string(),
            SlotKind::File => "File".to_string(),
            SlotKind::Bin if a.dock.as_ref().and_then(|ds| ds.bin_full) == Some(false) => "Empty".to_string(),
            SlotKind::Bin => "Has items".to_string(),
            SlotKind::Group => format!("{} apps", s.members.len()),
            _ => String::new(),
        };
        if !s.name.is_empty() && !sub.is_empty() {
            e.push(Entry::header(s.name.clone(), sub, image));
            e.push(Entry::Sep);
        }
        match s.kind {
            SlotKind::App => {
                for (n, h) in s.windows.iter().take(12).enumerate() {
                    let t = window_title(*h);
                    e.push(Entry::item(M_WINDOW + n as u32, if t.is_empty() { s.name.clone() } else { t }).icon(WINDOW_GLYPH));
                }
                if !s.windows.is_empty() {
                    e.push(Entry::Sep);
                }
                // The app's own entries, as the taskbar shows them: its categories, then its tasks.
                jump = jump_list(ds, s);
                let mut last: Option<Option<&str>> = None;
                for (i, t) in jump.iter().enumerate().take(80) {
                    if last != Some(t.category.as_deref()) {
                        if last.is_some() {
                            e.push(Entry::Sep);
                        }
                        e.push(Entry::note(t.category.clone().unwrap_or_else(|| "Tasks".into())));
                        last = Some(t.category.as_deref());
                    }
                    let it = Entry::item(M_JUMP + i as u32, t.title.clone());
                    e.push(if t.category.is_some() { it.icon(ic::DOC) } else { it });
                }
                if !jump.is_empty() {
                    e.push(Entry::Sep);
                }
                // With the app's own "New window" above, this one is the app itself (as on the taskbar).
                let label = if !jump.is_empty() { s.name.clone() } else if s.windows.is_empty() { format!("Open {}", s.name) } else { "New window".into() };
                e.push(Entry::item(M_NEW, label).icon(ic::OPEN));
                e.push(Entry::check(M_PIN, "Keep in dock", s.item.is_some()).icon(ic::PIN));
                e.push(Entry::item(M_LOCATION, "Open file location").icon(ic::FOLDER_OPEN));
                if !s.windows.is_empty() {
                    e.push(Entry::Sep);
                    e.push(Entry::item(M_CLOSE, if s.windows.len() > 1 { "Close all windows" } else { "Close window" }).icon(ic::CLOSE));
                    e.push(Entry::item(M_END_TASK, "End task").icon(END_GLYPH).danger());
                }
            }
            SlotKind::File | SlotKind::Folder => {
                e.push(Entry::item(M_NEW, "Open").icon(ic::OPEN));
                e.push(Entry::item(M_LOCATION, "Show in folder").icon(ic::FOLDER_OPEN));
                e.push(Entry::item(M_REMOVE, "Remove from dock").icon(ic::REMOVE));
            }
            SlotKind::Bin => {
                e.push(Entry::item(M_NEW, "Open").icon(ic::OPEN));
                let full = a.dock.as_ref().and_then(|ds| ds.bin_full).unwrap_or(true);
                e.push(Entry::item(M_EMPTY_BIN, "Empty Recycle Bin").icon(ic::DELETE).danger().enabled(full));
                e.push(Entry::item(M_REMOVE, "Remove from dock").icon(ic::REMOVE));
            }
            SlotKind::Separator | SlotKind::Spacer(_) if s.item.is_some() => e.push(Entry::item(M_REMOVE, "Remove").icon(ic::REMOVE)),
            _ => {}
        }
        if let (SlotKind::App, Some(_), Some(_)) = (s.kind, s.item, s.app.as_ref()) {
            e.push(Entry::Sep);
            e.push(Entry::item(M_GROUP_NEW, "Add to new group").icon(ic::ADD));
            for (n, it) in a.store.dock.items.iter().filter(|i| matches!(i.kind, DockKind::Group { .. })).enumerate().take(50) {
                if let DockKind::Group { name, .. } = &it.kind {
                    e.push(Entry::item(M_GROUP + n as u32, format!("Add to “{}”", it.label.as_deref().unwrap_or(name))).icon(ic::APPS));
                }
            }
        }
        if s.kind == SlotKind::Group {
            e.push(Entry::item(M_UNGROUP, "Ungroup").icon(ic::APPS));
            e.push(Entry::item(M_REMOVE, "Remove from dock").icon(ic::REMOVE));
        }
        // Moving without dragging (keyboard and screen-reader users).
        if s.item.is_some() {
            e.push(Entry::Sep);
            e.push(Entry::item(M_LEFT, if d.edge == 0 { "Move left" } else { "Move up" }).icon(if d.edge == 0 { ic::BACK } else { ic::CHEVRON_UP }));
            e.push(Entry::item(M_RIGHT, if d.edge == 0 { "Move right" } else { "Move down" }).icon(if d.edge == 0 { ic::FORWARD } else { ic::CHEVRON_DOWN }));
        }
    }
    if !e.is_empty() {
        e.push(Entry::Sep);
    }
    e.push(Entry::item(M_ADD_APPS, "Add apps…").icon(ic::ADD));
    e.push(Entry::item(M_ADD_SEP, "Add separator").icon(SEPARATOR_GLYPH));
    e.push(Entry::item(M_ADD_SPACE, "Add spacer").icon(SPACER_GLYPH));
    if !has_bin {
        e.push(Entry::item(M_ADD_BIN, "Add Recycle Bin").icon(ic::DELETE));
    }
    if !a.store.dock.items.iter().any(|i| matches!(&i.kind, DockKind::App { app } if app == START)) {
        e.push(Entry::item(M_ADD_START, "Add Start button").icon(ic::HOME));
    }
    e.push(Entry::Sep);
    e.push(Entry::item(M_SETTINGS, "Dock settings…").icon(ic::SETTINGS));
    e.push(Entry::item(M_OFF, "Turn off dock").icon(ic::POWER));
    if let Some(ds) = a.dock.as_mut() {
        ds.jump = jump;
    }
    e
}

/// Run a menu choice. True: open Settings on the Dock page (after App is released).
fn menu_cmd(a: &mut App, wi: usize, key: &str, cmd: u32) -> bool {
    let slot = a.dock.as_ref().and_then(|ds| ds.wins.get(wi)).and_then(|d| d.slots.iter().find(|s| s.key == key).cloned());
    // New items go after the clicked pinned item, else at the end of the pinned items.
    let pos = slot.as_ref().and_then(|s| s.item).and_then(|id| a.store.dock.items.iter().position(|i| i.id == id));
    let at = pos.map_or(a.store.dock.items.len(), |p| p + 1);
    let changed = match cmd {
        M_NEW => {
            click(a, wi, key, true, false, false);
            false
        }
        c if (M_JUMP..M_JUMP + 100).contains(&c) => {
            if let Some(t) = a.dock.as_ref().and_then(|ds| ds.jump.get((c - M_JUMP) as usize)) {
                jumplist::run(t);
            }
            false
        }
        M_LOCATION => {
            if let Some(s) = slot.as_ref().filter(|s| matches!(s.kind, SlotKind::File | SlotKind::Folder)) {
                crate::sys::reveal(&s.icon);
            } else {
                click(a, wi, key, false, true, false);
            }
            false
        }
        M_PIN => {
            let Some(s) = slot else { return false };
            match s.item {
                Some(id) => a.store.dock.items.retain(|i| i.id != id),
                None => {
                    if let Some(id) = pin_id(a, &s) {
                        let end = a.store.dock.items.iter().rposition(|i| !matches!(i.kind, DockKind::RecycleBin | DockKind::Separator)).map_or(a.store.dock.items.len(), |p| p + 1);
                        a.store.dock.add(end, DockKind::App { app: id });
                    }
                }
            }
            true
        }
        M_END_TASK => {
            end_task(&slot.map(|s| s.windows).unwrap_or_default());
            false
        }
        M_CLOSE => {
            for h in slot.map(|s| s.windows).unwrap_or_default() {
                unsafe {
                    let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            false
        }
        M_ADD_SEP => {
            a.store.dock.add(at, DockKind::Separator);
            true
        }
        M_ADD_SPACE => {
            a.store.dock.add(at, DockKind::Spacer { w: 0.5 });
            true
        }
        M_ADD_BIN => {
            let end = a.store.dock.items.len();
            a.store.dock.add(end, DockKind::RecycleBin);
            true
        }
        M_ADD_APPS => {
            if let Some(ds) = a.dock.as_mut() {
                ds.job = Some(Job::Apps { at, page: None, query: String::new() });
            }
            false
        }
        M_ADD_START => {
            // First on the dock, where the Start button sits on the taskbar.
            a.store.dock.add(0, DockKind::App { app: START.into() });
            true
        }
        M_EMPTY_BIN => {
            // Windows asks for confirmation itself.
            std::thread::spawn(|| {
                crate::sys::com_mta();
                unsafe {
                    let _ = windows::Win32::UI::Shell::SHEmptyRecycleBinW(None, windows::core::PCWSTR::null(), 0);
                }
                crate::sys::post_raw(WM_DOCK_REFRESH, 0, 0);
            });
            false
        }
        M_GROUP_NEW | M_GROUP..M_JUMP => {
            let (Some(p), Some(app)) = (pos, slot.as_ref().and_then(|s| s.app.clone())) else { return false };
            if cmd == M_GROUP_NEW {
                let id = a.store.dock.items[p].id;
                a.store.dock.items[p] = DockItem { id, kind: DockKind::Group { name: "Group".into(), apps: vec![app] }, label: None };
            } else {
                let Some(g) = a.store.dock.items.iter().enumerate().filter(|(_, i)| matches!(i.kind, DockKind::Group { .. })).map(|(j, _)| j).nth((cmd - M_GROUP) as usize) else { return false };
                if let DockKind::Group { apps, .. } = &mut a.store.dock.items[g].kind {
                    if !apps.contains(&app) {
                        apps.push(app);
                    }
                }
                a.store.dock.items.remove(p);
            }
            true
        }
        M_UNGROUP => {
            let Some(p) = pos else { return false };
            if let DockKind::Group { apps, .. } = a.store.dock.items[p].kind.clone() {
                a.store.dock.items.remove(p);
                for (n, app) in apps.into_iter().enumerate() {
                    a.store.dock.add(p + n, DockKind::App { app });
                }
            }
            true
        }
        M_REMOVE => {
            if let Some(id) = slot.and_then(|s| s.item) {
                a.store.dock.items.retain(|i| i.id != id);
            }
            true
        }
        M_LEFT | M_RIGHT => {
            let Some(p) = pos else { return false };
            let to = if cmd == M_LEFT { p.checked_sub(1) } else { Some(p + 1).filter(|&q| q < a.store.dock.items.len()) };
            match to {
                Some(q) => {
                    a.store.dock.items.swap(p, q);
                    true
                }
                None => false,
            }
        }
        M_OFF => {
            a.store.dock.on = false;
            a.store.save();
            sync(a);
            false
        }
        M_SETTINGS => return true,
        c if c >= M_WINDOW => {
            if let Some(h) = slot.and_then(|s| s.windows.get((c - M_WINDOW) as usize).copied()) {
                activate(h);
            }
            false
        }
        _ => false,
    };
    if changed {
        a.store.save();
        rebuild(a);
    }
    false
}

/// With the notch's full-screen check: hide a dock while a full-screen app runs on its display.
/// The dock stays out of the way: always (auto-hide), on request (the hotkey), or while the app
/// in front is maximized on its display.
/// Which window Alt+Tab has selected. Windows 11's switcher tells no one (no accessible focus or
/// selection), so, as Muelle does, it is worked out the way the switcher moves: it lists windows
/// from the most recently used, starts on the second (the last with Alt+Shift+Tab, the first when
/// opened from the desktop), and each Tab moves one on, Shift+Tab one back.
#[derive(Clone, Debug, PartialEq)]
struct Follow {
    order: Vec<HWND>,
    index: usize,
    /// The Tab that opened the switcher is still down: not a new press.
    tab_down: bool,
}

impl Follow {
    fn start(order: Vec<HWND>, shift: bool, from_listed: bool) -> Option<Self> {
        if order.len() < 2 {
            return None;
        }
        let index = if shift { order.len() - 1 } else if from_listed { 1 } else { 0 };
        Some(Self { order, index, tab_down: true })
    }

    /// One poll: `alive[i]` whether `order[i]` is still listed (the switcher can close windows),
    /// and the Tab and Shift keys. `None` once the selection can't be followed any more.
    fn step(&mut self, alive: &[bool], tab: bool, shift: bool, lost: bool) -> Option<()> {
        if lost {
            return None;
        }
        // A window closed from the switcher leaves the list; the selection keeps its place.
        let left = alive.iter().filter(|a| **a).count();
        if left == 0 {
            return None;
        }
        let closed_before = alive[..self.index.min(alive.len())].iter().filter(|a| !**a).count();
        let mut i = 0;
        self.order.retain(|_| {
            i += 1;
            alive[i - 1]
        });
        self.index = (self.index - closed_before).min(left - 1);
        let pressed = tab && !self.tab_down;
        self.tab_down = tab;
        if pressed {
            let n = self.order.len();
            self.index = if shift { (self.index + n - 1) % n } else { (self.index + 1) % n };
        }
        Some(())
    }

    fn selected(&self) -> HWND {
        self.order[self.index]
    }
}

/// Alt+Tab lists more than this desktop's windows (Edge tabs, other desktops): its order can't be
/// worked out from the windows alone.
fn alt_tab_lists_more(edge_open: bool) -> bool {
    const ADVANCED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
    // Absent means the default: three Edge tabs, this desktop only.
    let tabs = crate::setup::reg_dword(ADVANCED, "MultiTaskingAltTabFilter").unwrap_or(2) != 3;
    let all_desktops = crate::setup::reg_dword(ADVANCED, "VirtualDesktopAltTabFilter").unwrap_or(1) == 0;
    (tabs && edge_open) || all_desktops
}

/// Starts following the switcher's selection (`switcher` just saw it open).
fn follow_start(a: &mut App) {
    let key = |k: VIRTUAL_KEY| unsafe { GetAsyncKeyState(k.0 as i32) < 0 };
    let Some(ds) = a.dock.as_mut() else { return };
    ds.follow = None;
    if !key(VK_MENU) || key(VK_LWIN) || key(VK_RWIN) {
        return;
    }
    // EnumWindows order: topmost first, which is the order of last use.
    let order: Vec<HWND> = apps::app_windows(&mut ds.ids).into_iter().map(|w| w.hwnd).collect();
    let edge = ds.running.iter().any(|w| w.exe.ends_with("\\msedge.exe"));
    if alt_tab_lists_more(edge) {
        return;
    }
    let from_listed = order.first() == Some(&ds.last_front);
    ds.follow = Follow::start(order, key(VK_SHIFT), from_listed);
    follow_point(a);
}

/// One poll of the switcher's selection while it is open.
fn follow_poll(a: &mut App) {
    let key = |k: VIRTUAL_KEY| unsafe { GetAsyncKeyState(k.0 as i32) < 0 };
    let Some(f) = a.dock.as_mut().and_then(|ds| ds.follow.as_mut()) else { return };
    // Arrows and Home/End move the selection in ways that can't be followed: the highlight goes
    // rather than point at the wrong app.
    let lost = [VK_LEFT, VK_RIGHT, VK_UP, VK_DOWN, VK_HOME, VK_END].into_iter().any(key);
    let alive: Vec<bool> = f.order.iter().map(|h| unsafe { IsWindow(Some(*h)).as_bool() && IsWindowVisible(*h).as_bool() }).collect();
    let before = f.selected();
    if f.step(&alive, key(VK_TAB), key(VK_SHIFT), lost).is_none() {
        follow_stop(a);
    } else if f.selected() != before {
        follow_point(a);
    }
}

/// Magnifies the dock icon of the selected window, as if the pointer rested on it, with its name.
fn follow_point(a: &mut App) {
    let Some(ds) = a.dock.as_ref() else { return };
    let Some(sel) = ds.follow.as_ref().map(Follow::selected) else { return };
    let mon = unsafe { MonitorFromWindow(sel, MONITOR_DEFAULTTONEAREST) };
    let at = ds.wins.iter().enumerate().filter(|(_, d)| d.mon == mon).chain(ds.wins.iter().enumerate()).find_map(|(wi, d)| {
        let s = d.slots.iter().find(|s| !s.leaving && (s.windows.contains(&sel)))?;
        Some((wi, s.key.clone(), d.tracking))
    });
    match at {
        // The pointer on the dock wins.
        Some((_, _, true)) => {}
        Some((wi, key, false)) => point_at(a, wi, &key),
        None => follow_unpoint(a),
    }
}

fn follow_stop(a: &mut App) {
    if let Some(ds) = a.dock.as_mut() {
        ds.follow = None;
    }
    follow_unpoint(a);
}

fn follow_unpoint(a: &mut App) {
    let cfg = a.store.dock.clone();
    let Some(ds) = a.dock.as_mut() else { return };
    if ds.focus.is_some() {
        return;
    }
    for d in ds.wins.iter_mut().filter(|d| !d.tracking && d.hot.is_some()) {
        d.intensity.to(0.0, shrink(&cfg));
        d.hot = None;
        d.label.to(0.0, sp(0.12, 0.0));
        d.dirty = true;
    }
}

/// Windows' Alt+Tab switcher (or Task View, which shares its window).
fn is_task_switcher(h: HWND) -> bool {
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(h, &mut buf) }.max(0) as usize;
    matches!(String::from_utf16_lossy(&buf[..n]).as_str(), "XamlExplorerHostIslandWindow" | "MultitaskingViewFrame")
}

/// Alt+Tab opened or closed (from the foreground hook, and polled while open): a dock that hides
/// comes up to show the open apps, and goes again when the switcher closes, as Muelle's does.
/// Task View alone (Win+Tab) is left alone: its desktops sit along the bottom edge.
fn switcher(a: &mut App) {
    let cfg = a.store.dock.clone();
    let Some(ds) = a.dock.as_mut() else { return };
    let fg = unsafe { GetForegroundWindow() };
    let alt = unsafe { GetAsyncKeyState(VK_MENU.0 as i32) < 0 };
    let open = cfg.on && is_task_switcher(fg) && (alt || ds.switching);
    if open == ds.switching {
        if open {
            if let Some(d) = ds.wins.first() {
                unsafe { SetTimer(Some(d.hwnd), T_SWITCH, 40, None) };
            }
            follow_poll(a);
        } else if !is_task_switcher(fg) && !fg.is_invalid() {
            ds.last_front = fg;
        }
        return;
    }
    ds.switching = open;
    if open {
        ds.flights.clear();
        if let Some(p) = ds.preview.take() {
            preview::close(p);
        }
    }
    if let (true, Some(d)) = (open, ds.wins.first()) {
        // Often enough to catch every Tab press.
        unsafe { SetTimer(Some(d.hwnd), T_SWITCH, 40, None) };
    }
    if !open {
        for d in ds.wins.iter_mut().filter(|d| !d.tracking) {
            d.tuck.peek = false; // gone with the switcher, not after it
        }
    }
    stow(a);
    if open {
        follow_start(a);
    } else {
        follow_stop(a);
    }
}

fn auto_hides(cfg: &DockCfg, user_hidden: bool, d: &Dock) -> bool {
    cfg.autohide || user_hidden || d.covered || d.full
}

/// The pointer is in the top band of `h` (caption, tab strip), where close buttons are.
fn press_in_caption(h: HWND) -> bool {
    let mut p = POINT::default();
    // What shows of it: a maximized window's own top lies a few pixels off its display.
    let Some(r) = flight::frame_bounds(h) else { return false };
    if unsafe { GetCursorPos(&mut p) }.is_err() {
        return false;
    }
    let band = (CAPTION_BAND_DIPS * unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(h) }.max(96) as f32 / 96.0) as i32;
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.top + band
}

/// Height of the band at a window's top where a press copies it (DIPs): captions, tab strips.
const CAPTION_BAND_DIPS: f32 = 56.0;

/// Coalesced: the app in front moved, resized, maximized or minimized (see `dodge_hooks`).
pub const WM_DOCK_DODGE: u32 = WM_APP + 93;
static DODGE_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

unsafe extern "system" fn dodge_event(_: HWINEVENTHOOK, event: u32, hwnd: HWND, id_object: i32, id_child: i32, _: u32, _: u32) {
    // The foreground app's own (see `dodge_hooks`): copies for the close animation, and closes.
    match event {
        // A press in the caption may be on the close button (or a tab's): the copy is made fresh.
        // Presses in the content don't copy (that cost a screen copy per click).
        EVENT_SYSTEM_CAPTURESTART => {
            let fg = unsafe { GetForegroundWindow() };
            if press_in_caption(fg) {
                flight::face(fg, true);
            }
            return;
        }
        // A drag or resize: the copy behind goes at once, and is made again where it ends.
        EVENT_SYSTEM_MOVESIZESTART => {
            flight::face_moving(hwnd, true);
            return;
        }
        EVENT_SYSTEM_MOVESIZEEND => {
            flight::face_moving(hwnd, false);
            return;
        }
        EVENT_OBJECT_SHOW if id_object == OBJID_WINDOW.0 && id_child == 0 => {
            // An app window shown again (from the tray, say): calmed once its open animation has
            // played. Only app windows: menus and tooltips would keep pushing the rescan back.
            if apps::is_app_window(hwnd) {
                crate::with_app_pub(|a| rescan_soon(a));
            }
            return;
        }
        EVENT_SYSTEM_CAPTUREEND | EVENT_OBJECT_SHOW | EVENT_OBJECT_DESTROY => return,
        EVENT_OBJECT_HIDE => {
            if id_object == OBJID_WINDOW.0 && id_child == 0 && crate::with_app_pub(|a| window_hidden(a, hwnd)).is_none() {
                flight::uncalm(hwnd);
            }
            return;
        }
        _ => {}
    }
    if event == EVENT_SYSTEM_MINIMIZESTART {
        flight::face_minimizing(hwnd); // its close copy covers it until the genie's stand-in is up
        // The genie, right here when the App is free: the window has already vanished, and every
        // millisecond until its stand-in shows is a flash of the desktop.
        if crate::with_app_pub(|a| minimize_start(a, hwnd)).is_none() {
            crate::sys::post_raw(WM_DOCK_MIN, hwnd.0 as usize, 0);
        }
    } else if event == EVENT_SYSTEM_MINIMIZEEND {
        flight::forget(hwnd); // restored some other way: its genie copy is stale
    }
    if event == EVENT_SYSTEM_MINIMIZESTART || event == EVENT_SYSTEM_MINIMIZEEND {
        // Minimized-window tiles and dimmed icons follow at once.
        crate::sys::post_raw(WM_DOCK_REFRESH, 0, 0);
    } else if id_object == OBJID_WINDOW.0 && id_child == 0 {
        flight::remember(hwnd); // where it is, for when it minimizes
        flight::face_moved(hwnd);
    }
    // Moves of the window itself (not its caret, scroll bars …), and any minimize.
    let ours = event == EVENT_SYSTEM_MINIMIZESTART || event == EVENT_SYSTEM_MINIMIZEEND || (id_object == OBJID_WINDOW.0 && hwnd == unsafe { GetForegroundWindow() });
    if ours && !DODGE_PENDING.swap(true, std::sync::atomic::Ordering::Relaxed) {
        crate::sys::post_raw(WM_DOCK_DODGE, 0, 0);
    }
}

thread_local! {
    /// (minimize hook, the foreground process's location, hide and mouse-capture hooks, that process).
    static DODGE_HOOKS: std::cell::Cell<(isize, [isize; 3], u32)> = const { std::cell::Cell::new((0, [0; 3], 0)) };
}

/// Hooks for `dodge` and the genie: minimize everywhere (rare), and moves only in the foreground
/// app's process, so pointer moves and other apps' windows cost nothing. Off: all unhooked.
fn dodge_hooks(on: bool, fg: HWND) {
    let (mut min, mut loc, mut pid) = DODGE_HOOKS.get();
    let unhook = |h: isize| unsafe {
        if h != 0 {
            let _ = UnhookWinEvent(HWINEVENTHOOK(h as *mut _));
        }
    };
    let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
    if !on {
        unhook(min);
        loc.into_iter().for_each(unhook);
        DODGE_HOOKS.set((0, [0; 3], 0));
        return;
    }
    if min == 0 {
        min = unsafe { SetWinEventHook(EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND, None, Some(dodge_event), 0, 0, flags) }.0 as isize;
    }
    let mut p = 0u32;
    unsafe { GetWindowThreadProcessId(fg, Some(&mut p)) };
    if p != pid {
        loc.into_iter().for_each(unhook);
        let hook = |from: u32, to: u32| if p == 0 { 0 } else { unsafe { SetWinEventHook(from, to, None, Some(dodge_event), p, 0, flags) }.0 as isize };
        loc = [
            hook(EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
            // Hidden (closing) windows, for the close animation; mouse presses and the end of a
            // move, to copy the window for it.
            hook(EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
            hook(EVENT_SYSTEM_CAPTURESTART, EVENT_SYSTEM_MOVESIZEEND),
        ];
        pid = p;
    }
    DODGE_HOOKS.set((min, loc, pid));
}

/// The window in front changed, moved, or was maximized or minimized: what follows it does.
pub fn dodge(a: &mut App) {
    DODGE_PENDING.store(false, std::sync::atomic::Ordering::Relaxed);
    let cfg = a.store.dock.clone();
    let on = cfg.on && cfg.dodge && !cfg.autohide;
    let fg = unsafe { GetForegroundWindow() };
    dodge_hooks(on || genie_on(a) || (cfg.per_display && cfg.mode == 2), fg);
    start_hook(cfg.on);
    {
        // A new window in front: copy it for its close animation once it has painted.
        thread_local! {
            static FRONT: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
        }
        flight::face_check(fg);
        if FRONT.replace(fg.0 as isize) != fg.0 as isize && genie_on(a) {
            if let Some(d) = a.dock.as_ref().and_then(|ds| ds.wins.first()) {
                unsafe { SetTimer(Some(d.hwnd), T_FACE, 150, None) };
            }
        }
    }
    // "Each display's own windows": a window dragged to another display moves to that dock.
    if cfg.per_display && cfg.mode == 2 {
        thread_local! {
            static WHERE: std::cell::Cell<(isize, isize)> = const { std::cell::Cell::new((0, 0)) };
        }
        let now = (fg.0 as isize, unsafe { MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) }.0 as isize);
        let was = WHERE.replace(now);
        if was.0 == now.0 && was.1 != now.1 {
            refresh(a);
        }
    }
    recheck(a);
}

/// What covers each display looked at again, and each dock hidden or shown to match. Also run
/// every second, so a missed event never leaves a dock hidden (or out) for good.
pub fn recheck(a: &mut App) {
    let cfg = &a.store.dock;
    let Some(ds) = a.dock.as_ref() else { return };
    let fg = unsafe { GetForegroundWindow() };
    // A dock shows while its settings are being changed, and under Start (which sits on it).
    let settings = a.settings_win.as_ref().is_some_and(|s| s.hwnd == fg);
    let start = is_start(fg).is_some().then(|| unsafe { MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) });
    let covers: Vec<(bool, bool)> = ds
        .wins
        .iter()
        .map(|d| {
            let c = crate::edge::cover(d.mon);
            let dodges = cfg.dodge && !cfg.autohide && !settings && start != Some(d.mon);
            // Smart hide: also when the window in front merely reaches over the shelf.
            let covered = dodges && (crate::sys::maximized_on(d.mon, c.front, d.hwnd) || (cfg.smart_hide && crate::sys::covers(d.mon, c.front, d.hwnd, d.shelf_screen())));
            (covered, cfg.hide_fullscreen && c.full)
        })
        .collect();
    set_cover(a, &covers);
}

/// What covers each dock's display: (`covered`, `full`) for dock i.
fn set_cover(a: &mut App, covers: &[(bool, bool)]) {
    let Some(ds) = a.dock.as_mut() else { return };
    for (d, now) in ds.wins.iter_mut().zip(covers) {
        if (d.covered, d.full) != *now {
            (d.covered, d.full) = *now;
            d.pinned = false;
        }
    }
    stow(a);
}

/// Unread notifications changed: badges follow.
pub fn notes_changed(a: &mut App) {
    if a.dock.is_some() && a.store.dock.badges {
        rebuild(a);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_crashes_in_a_minute_is_a_loop() {
        let log = "3000 v1 a.rs:1 x\n50000 v1 a.rs:1 x\n61000 v1 a.rs:1 x\ngarbage\n";
        assert!(crash_loop(log, 61_500));
        assert!(!crash_loop(log, 100_000), "old crashes don't count");
        assert!(!crash_loop("61000 v1 x\n", 61_500));
    }

    #[test]
    fn motion_profiles_retime_springs() {
        let dur = |(k, _): (f32, f32)| std::f32::consts::TAU / k.sqrt();
        let bounce = |(k, c): (f32, f32)| 1.0 - c * dur((k, c)) / (2.0 * std::f32::consts::TAU);
        let apple = motion_spring(0, 1.0, 0.3, 0.2);
        assert!((dur(apple) - 0.3).abs() < 1e-3 && (bounce(apple) - 0.2).abs() < 1e-3, "Apple is the reference");
        let snappy = motion_spring(1, 1.0, 0.3, 0.2);
        assert!((dur(snappy) - 0.21).abs() < 1e-3 && bounce(snappy).abs() < 1e-3);
        assert!((bounce(motion_spring(2, 1.0, 0.3, 0.2)) - 0.35).abs() < 1e-3, "Playful adds bounce");
        assert!((dur(motion_spring(3, 1.0, 0.3, 0.2)) - 0.39).abs() < 1e-3, "Calm is slower");
        assert!(dur(motion_spring(4, 1.0, 0.3, 0.2)) <= 0.021, "Instant lands at once");
        assert!((dur(motion_spring(0, 2.0, 0.3, 0.0)) - 0.15).abs() < 1e-3, "speed scales durations");
        assert!(bounce(motion_spring(2, 1.0, 0.5, 0.55)) <= 0.6 + 1e-3, "bounce is capped");
    }

    #[test]
    fn decaying_bounce_halves_each_hop() {
        let at = |ms: u64| Bounce { start: Instant::now() - std::time::Duration::from_millis(ms), cycles: 5, height: 1.0, decay: true, glow: false }.level();
        let peak = |cycle: u64| at(cycle * (BOUNCE_SECS * 1000.0) as u64 + 350);
        assert!((peak(0) - 1.0).abs() < 0.05 && (peak(1) - 0.5).abs() < 0.05 && (peak(2) - 0.25).abs() < 0.05);
        let glow = Bounce { start: Instant::now() - std::time::Duration::from_millis(350), cycles: 1, height: 1.0, decay: false, glow: true };
        assert_eq!(glow.lift(), 0.0, "a glow never moves the icon");
        assert!(glow.level() > 0.9);
    }

    #[test]
    fn essentials_go_around_the_apps_once() {
        let app = |a: &str| DockKind::App { app: a.into() };
        let mut c = DockCfg { items: Vec::new(), ..DockCfg::default() };
        c.add(0, app("Brave"));
        c.add(1, app("Code"));
        c.add(2, DockKind::Separator);
        c.add(3, DockKind::File { path: r"C:
otes.txt".into() });
        add_essentials(&mut c, |_| true);
        let kinds: Vec<DockKind> = c.items.iter().map(|i| i.kind.clone()).collect();
        assert_eq!(kinds, vec![app(START), app(EXPLORER), app("Brave"), app("Code"), app(SETTINGS_APP), app(STORE_APP), DockKind::Separator, DockKind::File { path: r"C:
otes.txt".into() }, DockKind::Separator, DockKind::RecycleBin]);
        assert!(c.essentials && c.show_downloads);
        // Already there (any case), or not installed: not added again.
        let mut d = DockCfg { items: Vec::new(), ..DockCfg::default() };
        d.add(0, app("microsoft.windows.explorer"));
        d.add(1, DockKind::RecycleBin);
        add_essentials(&mut d, |id| id != STORE_APP);
        let kinds: Vec<DockKind> = d.items.iter().map(|i| i.kind.clone()).collect();
        assert_eq!(kinds, vec![app(START), app("microsoft.windows.explorer"), app(SETTINGS_APP), DockKind::RecycleBin]);
    }

    #[test]
    fn mac_apps_go_in_once_installed_with_brave_as_the_browser() {
        let app = |a: &str| DockKind::App { app: a.into() };
        let mut c = DockCfg { items: Vec::new(), ..DockCfg::default() };
        for (i, a) in [START, EXPLORER, "Code", SETTINGS_APP, STORE_APP].iter().enumerate() {
            c.add(i, app(a));
        }
        let have = ["Brave", "Microsoft.Office.OUTLOOK.EXE.15", "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"];
        add_mac_apps(&mut c, |id| have.contains(&id));
        let kinds: Vec<DockKind> = c.items.iter().map(|i| i.kind.clone()).collect();
        assert_eq!(kinds, vec![app(START), app(EXPLORER), app("Brave"), app("Code"), app(have[1]), app(have[2]), app(SETTINGS_APP), app(STORE_APP)]);
        assert!(c.mac_apps);
        // Again: nothing more.
        add_mac_apps(&mut c, |id| have.contains(&id));
        assert_eq!(c.items.len(), kinds.len());
        assert!(other_browser("MSEdge") && other_browser(r"C:\Program Files\Google\Chrome\Application\chrome.exe") && !other_browser("Brave"));
    }

    #[test]
    fn app_pages_keep_letters_together_and_stay_short() {
        let mk = |names: &[&str]| names.iter().map(|n| crate::launcher::AppEntry { name: n.to_string(), id: n.to_string() }).collect::<Vec<_>>();
        let few = mk(&["Brave", "Calculator", "Edge"]);
        assert_eq!(app_pages(&few), vec![("B – E".to_string(), 0..3)]);
        // 30 S apps and 5 T apps: S is cut into pages of 18, T gets its own page.
        let mut names: Vec<String> = (0..30).map(|i| format!("S{i:02}")).collect();
        names.extend((0..5).map(|i| format!("T{i}")));
        let refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
        let p = app_pages(&mk(&refs));
        assert!(p.iter().all(|(_, r)| r.len() <= APPS_PAGE));
        assert_eq!(p.iter().map(|(_, r)| r.len()).sum::<usize>(), 35, "every app on a page");
        assert_eq!(p[0].0, "S00 – S17", "a letter split across pages: as much as tells them apart");
        assert_eq!(p.last().unwrap().0, "S18 – T", "the rest of S shares a page with T");
        let split = mk(&["Wave", "Whale", "Windows Media", "Windows Security", "Xbox"]);
        assert_eq!(app_pages(&split).iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>(), ["W – X"]);
        assert!(p.windows(2).all(|w| w[0].1.end == w[1].1.start));
    }

    #[test]
    fn apps_dragged_from_start_become_app_items() {
        assert_eq!(apps_folder_id("::{4234D49B-0245-4DF3-B780-3893943456E1}\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App").as_deref(), Some("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"));
        assert_eq!(apps_folder_id("shell:AppsFolder\\Brave").as_deref(), Some("Brave"));
        assert_eq!(apps_folder_id(r"C:\Windows\notepad.exe"), None);
    }

    #[test]
    fn bounce_rises_falls_and_lands() {
        assert_eq!(bounce_lift(0.0), 0.0);
        assert!((bounce_lift(0.35) - 1.0).abs() < 1e-4, "peak half way");
        assert!(bounce_lift(0.1) > 0.1 / 0.35, "rise decelerates (ahead of linear)");
        assert!(bounce_lift(0.35 + 0.1) > 1.0 - 0.1 / 0.35, "fall accelerates (slow at first)");
        assert!(bounce_lift(0.7) < 1e-4, "lands");
        assert!((bounce_lift(0.7 + 0.35) - 1.0).abs() < 1e-4, "next hop");
        let mut prev = bounce_lift(0.0);
        for i in 1..=1400 {
            let v = bounce_lift(i as f32 / 1000.0);
            assert!((v - prev).abs() < 0.02, "no jumps");
            prev = v;
        }
    }

    #[test]
    fn a_stopped_bounce_lands_first() {
        let mut b = Bounce { start: Instant::now() - std::time::Duration::from_millis(900), cycles: u32::MAX, height: 1.0, decay: false, glow: false };
        b.stop();
        assert_eq!(b.cycles, 2, "stopped in the second cycle: finishes it");
        assert!(!b.done());
    }

    #[test]
    fn names_from_paths() {
        assert_eq!(stem("C:\\Tools\\putty.exe"), "Putty");
        assert_eq!(stem("D:\\Docs\\report.final.pdf"), "Report.final");
        assert_eq!(stem("D:\\Docs\\Projects\\"), "Projects");
        assert_eq!(stem("C:\\Users\\me\\.config"), ".config");
    }

    #[test]
    fn the_watchdog_waits_for_its_process_and_leaves_a_clean_quit_alone() {
        let mut child = std::process::Command::new("cmd").args(["/c", "ping -n 2 127.0.0.1 >nul"]).spawn().expect("child");
        let t = Instant::now();
        guard(child.id());
        assert!(t.elapsed() >= std::time::Duration::from_millis(500), "it waited for the process");
        assert!(child.wait().expect("ended").success());
        guard(u32::MAX - 3); // no such process: returns at once
    }

    #[test]
    fn each_display_gets_its_own_windows() {
        let w = |n: isize| WinApp { hwnd: HWND(n as _), aumid: None, exe: format!(r"c:\a{n}.exe") };
        let (m1, m2) = (HMONITOR(1 as _), HMONITOR(2 as _));
        let rows = by_display(&[w(1), w(2), w(3)], &[m1, m2], |h| if h.0 as isize == 2 { m2 } else { m1 });
        let ids: Vec<Vec<isize>> = rows.iter().map(|r| r.iter().map(|x| x.hwnd.0 as isize).collect()).collect();
        assert_eq!(ids, vec![vec![1, 3], vec![2]]);
    }

    #[test]
    fn taskbar_pins_and_unpins_come_to_the_dock() {
        let mut cfg = DockCfg::default();
        cfg.add(0, DockKind::App { app: "a".into() });
        cfg.add(1, DockKind::RecycleBin);
        assert!(apply_pins(&mut cfg, vec!["a".into()]), "the first look is noted");
        assert_eq!(cfg.items.len(), 2, "and changes nothing");
        assert!(!apply_pins(&mut cfg, vec!["a".into()]));
        assert!(apply_pins(&mut cfg, vec!["a".into(), "b".into()]));
        let apps: Vec<String> = cfg.items.iter().map(|i| format!("{:?}", i.kind)).collect();
        assert!(apps[1].contains("\"b\"") && apps[2] == "RecycleBin", "pinned with the apps, before the bin: {apps:?}");
        assert!(apply_pins(&mut cfg, vec!["b".into()]), "unpinned on the taskbar");
        assert!(!cfg.items.iter().any(|i| matches!(&i.kind, DockKind::App { app } if app == "a")));
    }

    #[test]
    fn the_downloads_toggle_only_touches_its_own_tile() {
        let mut cfg = DockCfg::default();
        cfg.add(0, DockKind::RecycleBin);
        let mine = cfg.add(0, DockKind::File { path: r"c:\users\me\downloads".into() });
        assert!(!reconcile_downloads(&mut cfg, None), "off: a Downloads tile added by hand stays");
        cfg.show_downloads = true;
        assert!(reconcile_downloads(&mut cfg, Some(r"c:\dl".into())));
        let id = cfg.downloads_item.expect("added");
        assert_eq!(cfg.items.last().map(|i| i.kind.clone()), Some(DockKind::RecycleBin), "before the bin");
        assert!(!reconcile_downloads(&mut cfg, None), "nothing to do");
        cfg.show_downloads = false;
        assert!(reconcile_downloads(&mut cfg, None));
        assert!(!cfg.items.iter().any(|i| i.id == id) && cfg.items.iter().any(|i| i.id == mine));
        cfg.show_downloads = true;
        reconcile_downloads(&mut cfg, Some(r"c:\dl".into()));
        let id = cfg.downloads_item.unwrap();
        cfg.items.retain(|i| i.id != id); // removed from the dock by hand
        assert!(reconcile_downloads(&mut cfg, None));
        assert!(!cfg.show_downloads, "the toggle follows");
    }

    /// A hidden dock window of its own: a minimized window's tile, still growing in, is where the
    /// genie lands; its live thumbnail is registered, hidden while the window flies, and dropped
    /// with the tile.
    #[test]
    #[ignore = "creates a hidden dock window and a small window of its own"]
    fn native_minimized_tiles_land_the_genie_and_carry_a_thumbnail() {
        unsafe {
            let _ = windows::Win32::System::Ole::OleInitialize(None);
            let win = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, windows::core::w!("STATIC"), windows::core::w!("Piko tile thumb test"), WS_OVERLAPPEDWINDOW, -3000, -3000, 320, 200, None, None, None, None).expect("window");
            let _ = ShowWindow(win, SW_SHOWNOACTIVATE);
            let cfg = DockCfg { on: true, ..DockCfg::default() };
            let mut d = create().expect("dock");
            place(&mut d, &cfg, &theme::APPLE);
            let mut app = Slot::blank("i1".into(), SlotKind::App);
            app.windows = vec![win];
            apply_slots(&mut d, vec![app.clone()]);
            d.lay = layout(&d, &cfg, &theme::APPLE, true);
            let mut tile = Slot::blank(format!("w{}", win.0 as isize), SlotKind::Window);
            tile.windows = vec![win];
            apply_slots(&mut d, vec![app.clone(), Slot::blank("sepw".into(), SlotKind::Separator), tile.clone()]);
            assert!(d.fx_appear(&tile.key) < 0.01, "the new tile starts small");
            let land = landing(&mut d, &cfg, &theme::APPLE, true, 2);
            // The row once the tile has grown in.
            for f in d.fx.values_mut() {
                f.appear.value = 1.0;
            }
            let full = layout(&d, &cfg, &theme::APPLE, true);
            let (icon, rest) = (d.slot_screen_in(&full, 0), d.slot_screen_in(&full, 2));
            d.fx.get_mut(&tile.key).unwrap().appear.value = 0.0;
            assert!(land[2] > 10.0 && land[3] > 10.0, "a full-size landing spot: {land:?}");
            assert_eq!(land, rest, "exactly where the tile will rest");
            assert!(land[0] > icon[0] + icon[2], "to the right of the app's icon: {land:?} {icon:?}");
            assert!(d.fx_appear(&tile.key) < 0.01, "the tile still grows in");
            // Grown in and shown.
            apply_slots(&mut d, vec![app.clone(), Slot::blank("sepw".into(), SlotKind::Separator), tile.clone()]);
            if let Some(f) = d.fx.get_mut(&tile.key) {
                f.appear.snap(1.0);
            }
            d.reveal.snap(1.0);
            d.lay = layout(&d, &cfg, &theme::APPLE, true);
            sync_window_thumbs(&mut d, &HashSet::new());
            assert!(d.thumbs.contains_key(&(win.0 as isize)), "its live thumbnail is up");
            sync_window_thumbs(&mut d, &HashSet::from([win.0 as isize]));
            assert!(d.thumbs.contains_key(&(win.0 as isize)), "kept (hidden) while it flies");
            d.slots.retain(|s| s.kind != SlotKind::Window);
            sync_window_thumbs(&mut d, &HashSet::new());
            assert!(d.thumbs.is_empty(), "dropped with its tile");
            destroy(d);
            let _ = DestroyWindow(win);
        }
    }

    /// "Hide when covered" against a real window of another process: a form placed over the shelf
    /// counts, the same form moved off it doesn't.
    #[test]
    #[ignore = "starts PowerShell with a transparent form for a few seconds"]
    fn native_a_window_over_the_shelf_covers_it() {
        let title = format!("Piko cover test {}", std::process::id());
        let script = format!("Add-Type -AssemblyName System.Windows.Forms; $f = New-Object Windows.Forms.Form; $f.Text = '{title}'; $f.StartPosition = 'Manual'; $f.Location = New-Object Drawing.Point(100, 100); $f.Size = New-Object Drawing.Size(400, 300); $f.Opacity = 0; [void]$f.ShowDialog()");
        let mut child = std::process::Command::new("powershell").args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script]).spawn().expect("powershell");
        let wide: Vec<u16> = title.encode_utf16().chain([0]).collect();
        let t = Instant::now();
        let h = loop {
            if let Ok(h) = unsafe { FindWindowW(None, windows::core::PCWSTR(wide.as_ptr())) } {
                break h;
            }
            assert!(t.elapsed() < std::time::Duration::from_secs(20), "the form appears");
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        std::thread::sleep(std::time::Duration::from_millis(300));
        let mon = unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) };
        let mut r = RECT::default();
        unsafe {
            let _ = GetWindowRect(h, &mut r);
        }
        let over = RECT { left: r.left + 50, top: r.bottom - 20, right: r.left + 150, bottom: r.bottom + 40 };
        let below = RECT { left: r.left, top: r.bottom + 30, right: r.right, bottom: r.bottom + 90 };
        let (hit, miss) = (crate::sys::covers(mon, h, HWND::default(), over), crate::sys::covers(mon, h, HWND::default(), below));
        let _ = child.kill();
        let _ = child.wait();
        assert!(hit, "a window reaching over the shelf covers it");
        assert!(!miss, "one ending above it doesn't");
    }

    /// The switcher is known by its window class (checked with a window of that class of our own).
    #[test]
    #[ignore = "registers a window class named like Windows' Alt+Tab switcher in this test process"]
    fn native_the_alt_tab_switcher_is_recognised() {
        unsafe {
            let inst = GetModuleHandleW(None).expect("module");
            let class = windows::core::w!("XamlExplorerHostIslandWindow");
            unsafe extern "system" fn wp(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
                unsafe { DefWindowProcW(h, m, w, l) }
            }
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wp), hInstance: inst.into(), lpszClassName: class, ..Default::default() });
            let h = CreateWindowExW(WS_EX_TOOLWINDOW, class, windows::core::w!(""), WS_POPUP, 0, 0, 1, 1, None, None, Some(inst.into()), None).expect("window");
            let other = CreateWindowExW(WS_EX_TOOLWINDOW, windows::core::w!("STATIC"), windows::core::w!(""), WS_POPUP, 0, 0, 1, 1, None, None, None, None).expect("window");
            assert!(is_task_switcher(h));
            assert!(!is_task_switcher(other));
            let _ = DestroyWindow(h);
            let _ = DestroyWindow(other);
        }
    }

    /// Renders the dock in each glass style over a colourful backdrop window of its own and saves
    /// PNGs into `PIKO_SHOTS` (a directory), to look at. Shows two windows for a few seconds.
    #[test]
    #[ignore = "shows a backdrop and a dock window for a few seconds; writes PNGs to PIKO_SHOTS"]
    fn native_render_glass_styles() {
        let Some(dir) = std::env::var_os("PIKO_SHOTS") else { return };
        unsafe extern "system" fn paint(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            use windows::Win32::Graphics::Gdi::*;
            if m == WM_PAINT {
                let mut ps = PAINTSTRUCT::default();
                let dc = unsafe { BeginPaint(h, &mut ps) };
                // A wallpaper stand-in: bands of greens, blues and warm colours, with light spots.
                let cols = [0x2f6b3a, 0x4f8f45, 0x86b25a, 0xd9c36a, 0x3b78b8, 0x6aa3d8, 0xc0705a, 0x264d2c];
                for i in 0..48i32 {
                    let c = cols[((i * 5 + i / 3) as usize) % cols.len()];
                    let b = unsafe { CreateSolidBrush(windows::Win32::Foundation::COLORREF(((c & 0xff) << 16) | (c & 0xff00) | ((c >> 16) & 0xff))) };
                    let r = RECT { left: i * 30, top: 0, right: i * 30 + 30, bottom: 400 };
                    unsafe { FillRect(dc, &r, b) };
                    let spot = RECT { left: i * 30 + 8, top: 60 + (i * 37) % 200, right: i * 30 + 20, bottom: 72 + (i * 37) % 200 };
                    let w = unsafe { CreateSolidBrush(windows::Win32::Foundation::COLORREF(0xf0f0f0)) };
                    unsafe { FillRect(dc, &spot, w) };
                    unsafe {
                        let _ = DeleteObject(b.into());
                        let _ = DeleteObject(w.into());
                    }
                }
                unsafe {
                    let _ = EndPaint(h, &ps);
                }
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(h, m, w, l) }
        }
        unsafe {
            let _ = windows::Win32::System::Ole::OleInitialize(None);
            let inst = GetModuleHandleW(None).expect("module");
            let class = windows::core::w!("PikoGlassBackdrop");
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(paint), hInstance: inst.into(), lpszClassName: class, ..Default::default() });
            let bg = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST, class, windows::core::w!(""), WS_POPUP, 200, 200, 1400, 400, None, None, Some(inst.into()), None).expect("backdrop");
            let _ = ShowWindow(bg, SW_SHOWNOACTIVATE);
            let mut a = App::new(crate::create_window().expect("window")).expect("app");
            let mut cfg = DockCfg { on: true, seeded: true, hotkey: false, dodge: false, ..DockCfg::default() };
            for (i, p) in [r"C:\Windows\explorer.exe", r"C:\Windows\notepad.exe", r"C:\Windows\regedit.exe", r"C:\Windows\System32\calc.exe", r"C:\Windows\System32\mspaint.exe"].iter().enumerate() {
                cfg.add(i, DockKind::File { path: p.to_string() });
            }
            cfg.add(0, DockKind::App { app: START.into() });
            let n = cfg.items.len();
            cfg.add(n, DockKind::Separator);
            cfg.add(n + 1, DockKind::RecycleBin);
            a.store.dock = cfg;
            let pump = || {
                let mut m = MSG::default();
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
            };
            for (name, appearance) in [("Glass", 2u8), ("Glass", 1), ("Black", 2), ("Accent", 2), ("Clear Glass", 2), ("Graphite", 1)] {
                a.store.dock.set_theme(name);
                a.store.settings.appearance = appearance;
                sync(&mut a);
                for _ in 0..40 {
                    frame(&mut a);
                    pump();
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
                let d = &a.dock.as_ref().unwrap().wins[0];
                let (h, s) = (d.hwnd, d.scale);
                let sr = d.rect(d.lay.shelf_m, d.lay.gap + d.lay.off, d.lay.shelf_w, d.lay.shelf_h);
                let mut wr = RECT::default();
                let _ = GetWindowRect(h, &mut wr);
                // The dock window moves over the backdrop, its shelf 100 px down.
                let (x, y) = (260 - (sr[0] * s) as i32, 300 - (sr[1] * s) as i32);
                let _ = SetWindowPos(h, Some(HWND_TOPMOST), x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
                for _ in 0..30 {
                    a.dock.as_mut().unwrap().wins[0].dirty = true;
                    frame(&mut a);
                    pump();
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
                let (gx, gy, gw, gh) = (240, 270, (sr[2] * s) as i32 + 40, (sr[3] * s) as i32 + 60);
                let px = crate::ocr::grab(gx, gy, gw, gh).expect("grab");
                let mut px = px;
                px.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 255);
                let png = crate::sys::png_bytes(gw as u32, gh as u32, &px).expect("png");
                let file = std::path::PathBuf::from(&dir).join(format!("{}-{}.png", name.replace(' ', "_"), if appearance == 1 { "light" } else { "dark" }));
                std::fs::write(file, png).expect("write");
                let _ = ShowWindow(h, SW_HIDE);
            }
            a.store.dock.on = false;
            sync(&mut a);
            let _ = DestroyWindow(bg);
        }
    }

    /// An app open only on the second display has its icon fetched, its tile found, and is not
    /// launched again from the first (its tile showed a letter there and never bounced).
    #[test]
    fn every_displays_dock_counts() {
        let mut a = App::new(crate::create_window().unwrap()).unwrap();
        let mut ds = Docks::new();
        ds.wins = vec![create().unwrap(), create().unwrap()];
        let mut s = Slot::blank("rx".into(), SlotKind::App);
        s.icon = r"c:\no\such.exe".into();
        s.windows = vec![HWND(9 as _)];
        ds.wins[1].slots = vec![s];
        assert_eq!(ds.key_of(HWND(9 as _)).as_deref(), Some("rx"));
        a.dock = Some(ds);
        request_icons(&mut a);
        assert!(a.icon_req.contains(&icon_key(r"c:\no\such.exe")), "asked for");
        a.dock.take().unwrap().wins.into_iter().for_each(destroy);
    }

    /// A tile pinned by its program goes by the app's Start entry: name, and an icon that outlives
    /// the updates that move the program.
    #[test]
    fn a_pinned_program_shows_as_its_start_entry() {
        let names = [crate::launcher::AppEntry { name: "Discord".into(), id: "com.squirrel.Discord".into() }];
        let mut expand = |id: &str| if id.starts_with("com.") { r"c:\x\discord\discord.exe".to_string() } else { id.to_lowercase() };
        let shown = face(&names, &mut expand, r"C:\X\Discord\app-1.0.9272\Discord.exe");
        assert_eq!(shown, ("Discord".into(), crate::launcher::shell_path("com.squirrel.Discord")));
        let other = face(&names, &mut expand, r"C:\X\tool.exe");
        assert_eq!(other, ("Tool".into(), r"C:\X\tool.exe".into()));
    }

    #[test]
    fn the_start_button_is_a_drawn_tile_that_matches_no_window() {
        let mut cfg = DockCfg::default();
        cfg.add(0, DockKind::App { app: START.into() });
        let mut ds = Docks::new();
        ds.running = vec![WinApp { hwnd: HWND(7 as _), aumid: None, exe: r"c:\explorer.exe".into() }];
        let slots = compute_slots(&mut ds, &cfg, &[], &HashMap::new());
        assert_eq!((slots[0].name.as_str(), slots[0].live), ("Start", 3));
        assert!(slots[0].windows.is_empty(), "no window is the Start button's");
    }

    /// With "show minimized windows", a minimized window gets its own tile in the right section,
    /// before the Recycle Bin, and stays in its app's tile.
    #[test]
    #[ignore = "creates and minimizes two small windows of its own"]
    fn native_minimized_windows_get_tiles_before_the_bin() {
        unsafe {
            let make = || {
                let h = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, windows::core::w!("STATIC"), windows::core::w!("Piko minimized tile test"), WS_OVERLAPPEDWINDOW, -3000, -3000, 200, 100, None, None, None, None).expect("window");
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                h
            };
            let (a, b) = (make(), make());
            let _ = ShowWindow(b, SW_MINIMIZE);
            let mut app = Slot::blank("i1".into(), SlotKind::App);
            app.windows = vec![a, b];
            app.icon = r"c:\app.exe".into();
            let mut slots = vec![app, Slot::blank("i2".into(), SlotKind::Bin)];
            let running = vec![WinApp { hwnd: a, aumid: None, exe: r"c:\app.exe".into() }, WinApp { hwnd: b, aumid: None, exe: r"c:\app.exe".into() }];
            add_minimized(&mut slots, &running);
            let keys: Vec<String> = slots.iter().map(|s| s.key.clone()).collect();
            let _ = DestroyWindow(a);
            let _ = DestroyWindow(b);
            assert_eq!(keys, ["i1".to_string(), "sepw".into(), format!("w{}", b.0 as isize), "i2".into()]);
            assert_eq!(slots[2].name, "Piko minimized tile test");
            assert_eq!(slots[2].icon, r"c:\app.exe", "its app's icon at the corner");
            assert!(slots[0].windows.contains(&b), "still in its app's tile");
        }
    }

    #[test]
    fn covered_means_sharing_area_with_the_shelf() {
        let r = |l, t, rr, b| RECT { left: l, top: t, right: rr, bottom: b };
        let shelf = r(600, 1000, 1300, 1080);
        assert!(crate::sys::overlaps(r(0, 0, 1920, 1020), shelf), "a tall window reaching over it");
        assert!(!crate::sys::overlaps(r(0, 0, 1920, 1000), shelf), "one ending right above it");
        assert!(!crate::sys::overlaps(r(1300, 0, 1920, 1080), shelf), "one beside it");
    }

    /// End task on a window of a process this test starts: the process ends.
    #[test]
    #[ignore = "starts PowerShell with an off-screen form for a few seconds"]
    fn native_end_task_ends_the_apps_process() {
        let title = format!("Piko end task test {}", std::process::id());
        let script = format!("Add-Type -AssemblyName System.Windows.Forms; $f = New-Object Windows.Forms.Form; $f.Text = '{title}'; $f.StartPosition = 'Manual'; $f.Location = New-Object Drawing.Point(-3000, -3000); $f.ShowInTaskbar = $false; [void]$f.ShowDialog()");
        let mut child = std::process::Command::new("powershell").args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script]).spawn().expect("powershell");
        let wide: Vec<u16> = title.encode_utf16().chain([0]).collect();
        let t = Instant::now();
        let h = loop {
            if let Ok(h) = unsafe { FindWindowW(None, windows::core::PCWSTR(wide.as_ptr())) } {
                break h;
            }
            assert!(t.elapsed() < std::time::Duration::from_secs(20), "the form appears");
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        end_task(&[h]);
        let t = Instant::now();
        while child.try_wait().expect("status").is_none() {
            assert!(t.elapsed() < std::time::Duration::from_secs(5), "the process ends");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        // An app window of Piko itself (here, the test) is never ended.
        end_task(&[HWND::default()]);
    }

    #[test]
    fn end_task_spares_shared_hosts() {
        assert!(shared_host(r"C:\Windows\System32\ApplicationFrameHost.exe"));
        assert!(shared_host("c:/windows/explorer.exe"));
        assert!(!shared_host(r"C:\Program Files\App\app.exe"));
    }

    #[test]
    fn alt_tab_selection_is_followed_from_the_keys() {
        let w = |n: isize| HWND(n as _);
        assert!(Follow::start(vec![w(1)], false, true).is_none(), "one window: nothing to follow");
        let mut f = Follow::start(vec![w(1), w(2), w(3)], false, true).unwrap();
        assert_eq!(f.selected(), w(2), "starts on the second");
        assert_eq!(Follow::start(vec![w(1), w(2), w(3)], true, true).unwrap().selected(), w(3), "Shift: the last");
        assert_eq!(Follow::start(vec![w(1), w(2)], false, false).unwrap().selected(), w(1), "from the desktop: the first");
        let all = [true; 3];
        f.step(&all, true, false, false).unwrap();
        assert_eq!(f.selected(), w(2), "the Tab that opened it is still down");
        f.step(&all, false, false, false).unwrap();
        f.step(&all, true, false, false).unwrap();
        assert_eq!(f.selected(), w(3), "Tab moves on");
        f.step(&all, false, false, false).unwrap();
        f.step(&all, true, false, false).unwrap();
        assert_eq!(f.selected(), w(1), "and wraps");
        f.step(&all, false, true, false).unwrap();
        f.step(&all, true, true, false).unwrap();
        assert_eq!(f.selected(), w(3), "Shift+Tab moves back");
        f.step(&[true, false, true], true, false, false).unwrap();
        assert_eq!((f.order.len(), f.selected()), (2, w(3)), "a closed window leaves; the selection keeps its place");
        assert!(f.step(&[true, true], false, false, true).is_none(), "an arrow key loses it");
        assert!(f.step(&[false, false], false, false, false).is_none());
    }

    #[test]
    fn each_display_can_have_its_own_dock_size() {
        let mut cfg = DockCfg::default();
        assert_eq!(display_size(&cfg, r"\.\DISPLAY1"), 1.0, "unlisted: as set");
        cfg.display_sizes = vec![(r"\.\DISPLAY2".into(), 80), (r"\.\DISPLAY3".into(), 400)];
        assert_eq!(display_size(&cfg, r"\.\DISPLAY2"), 0.8);
        assert_eq!(display_size(&cfg, r"\.\DISPLAY3"), 1.5, "a hand-edited value is kept in range");
    }

    #[test]
    fn closed_apps_become_recents_unless_pinned_or_running() {
        let w = |n: isize, exe: &str| WinApp { hwnd: HWND(n as _), aumid: None, exe: exe.into() };
        let mut cfg = DockCfg::default();
        cfg.add(0, DockKind::App { app: r"c:\pinned.exe".into() });
        let old = vec![w(1, r"c:\a.exe"), w(2, r"c:\pinned.exe"), w(3, r"c:\b.exe"), w(4, r"c:\b.exe")];
        assert!(note_recents(&mut cfg, &old, &[w(3, r"c:\b.exe")]), "a.exe closed");
        assert_eq!(cfg.recent, [r"c:\a.exe"], "pinned and still-running apps aren't recents");
        for x in ["c", "d", "e"] {
            note_recents(&mut cfg, &[w(9, &format!(r"c:\{x}.exe"))], &[]);
        }
        assert_eq!(cfg.recent, [r"c:\e.exe", r"c:\d.exe", r"c:\c.exe"], "newest first, three at most");
        assert!(note_recents(&mut cfg, &[], &[w(5, r"c:\d.exe")]), "started again: leaves the recents");
        assert_eq!(cfg.recent, [r"c:\e.exe", r"c:\c.exe"]);
        cfg.show_recents = true;
        let mut ds = Docks::new();
        let keys: Vec<String> = compute_slots(&mut ds, &cfg, &[], &HashMap::new()).into_iter().map(|s| s.key).collect();
        assert_eq!(keys, ["i1", "sep", r"rc:\e.exe", r"rc:\c.exe"]);
        cfg.recents = 1;
        let keys: Vec<String> = compute_slots(&mut ds, &cfg, &[], &HashMap::new()).into_iter().map(|s| s.key).collect();
        assert_eq!(keys, ["i1", "sep", r"rc:\e.exe"], "a lower count shows fewer at once");
        cfg.recents = 5;
        for x in ["f", "g", "h", "i"] {
            note_recents(&mut cfg, &[w(9, &format!(r"c:\{x}.exe"))], &[]);
        }
        assert_eq!(cfg.recent.len(), 5, "and keeps as many as chosen");
    }

    #[test]
    fn running_apps_join_the_apps_before_the_documents() {
        let mut ds = Docks::new();
        ds.running = vec![WinApp { hwnd: HWND(7 as _), aumid: None, exe: r"c:	oolsrave.exe".into() }];
        let mut cfg = DockCfg::default();
        for k in [DockKind::App { app: r"C:\Windows
otepad.exe".into() }, DockKind::Separator, DockKind::File { path: r"C:\Windows".into() }, DockKind::RecycleBin] {
            let at = cfg.items.len();
            cfg.add(at, k);
        }
        let keys: Vec<String> = compute_slots(&mut ds, &cfg, &[], &HashMap::new()).into_iter().map(|s| s.key).collect();
        assert_eq!(keys, ["i1", "sep", r"rc:	oolsrave.exe", "i2", "i3", "i4"]);
        // Only apps pinned: running ones go at the end, after the automatic separator.
        cfg.items.truncate(1);
        let keys: Vec<String> = compute_slots(&mut ds, &cfg, &[], &HashMap::new()).into_iter().map(|s| s.key).collect();
        assert_eq!(keys, ["i1", "sep", r"rc:	oolsrave.exe"]);
        // The user's own separator at the end is the divider: no second one.
        cfg.add(1, DockKind::Separator);
        let slots = compute_slots(&mut ds, &cfg, &[], &HashMap::new());
        assert_eq!(slots.iter().filter(|s| s.kind == SlotKind::Separator).count(), 1, "one divider");
        assert_eq!(slots.len(), 3);
    }

    #[test]
    fn groups_claim_their_apps_windows_and_live_tiles_are_found() {
        let mut ds = Docks::new();
        ds.running = vec![WinApp { hwnd: HWND(7 as _), aumid: None, exe: r"c:\tools\brave.exe".into() }];
        let mut cfg = DockCfg::default();
        cfg.add(0, DockKind::Group { name: "Web".into(), apps: vec![r"c:\tools\brave.exe".into(), r"c:\tools\other.exe".into()] });
        cfg.add(1, DockKind::App { app: "Microsoft.WindowsAlarms_8wekyb3d8bbwe!App".into() });
        let slots = compute_slots(&mut ds, &cfg, &[], &HashMap::new());
        let keys: Vec<&str> = slots.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(keys, ["i1", "i2"], "a running app inside a group isn't shown again on its own");
        assert_eq!(slots[0].kind, SlotKind::Group);
        assert_eq!(slots[0].members.len(), 2);
        assert_eq!(slots[0].windows, [HWND(7 as _)], "the group shows the dot of its open app");
        assert_eq!(slots[1].live, 2, "Alarms & Clock is a live clock");
    }

    /// Frame cost while the wave follows a pointer sweeping the row (a frame must fit well inside
    /// 16.7 ms, 6.9 ms at 144 Hz). `cargo test --release dock_frame_cost -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn dock_frame_cost() {
        unsafe {
            let _ = windows::Win32::System::Ole::OleInitialize(None);
        }
        let mut a = App::new(crate::create_window().expect("window")).expect("app");
        let mut cfg = DockCfg { on: true, seeded: true, hotkey: false, dodge: false, ..DockCfg::default() }; // not the desktop's maximized windows
        for i in 0..14 {
            let at = cfg.items.len();
            cfg.add(at, DockKind::File { path: if i % 2 == 0 { r"C:\Windows\notepad.exe".into() } else { r"C:\Windows\regedit.exe".into() } });
        }
        a.store.dock = cfg;
        sync(&mut a);
        for _ in 0..60 {
            frame(&mut a);
        }
        let (x0, x1, h) = {
            let d = &a.dock.as_ref().unwrap().wins[0];
            (d.lay.shelf_m, d.lay.shelf_m + d.lay.shelf_w, d.hwnd)
        };
        let mut times = Vec::new();
        for k in 0..240 {
            let m = x0 + (x1 - x0) * (k as f32 / 240.0);
            let d = &a.dock.as_ref().unwrap().wins[0];
            let r = d.rect(m, 10.0, 0.0, 0.0);
            let lp = LPARAM((((r[1] * d.scale) as isize) << 16) | ((r[0] * d.scale) as isize & 0xffff));
            on_msg(&mut a, h, WM_MOUSEMOVE, WPARAM(0), lp);
            let t = Instant::now();
            frame(&mut a);
            times.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        times.sort_by(|a, b| a.total_cmp(b));
        let p = |q: f64| times[((times.len() - 1) as f64 * q) as usize];
        println!("dock frame ms: p50 {:.2}  p95 {:.2}  max {:.2}", p(0.5), p(0.95), p(1.0));
        assert!(p(0.95) < 6.0, "p95 frame {:.2} ms", p(0.95));
    }

    #[test]
    fn row_origin_runs_start_to_end_and_centres_at_half() {
        // 1000 long, a 400 row, 20 of margin each side.
        assert_eq!(row_origin(1000.0, 400.0, 20.0, 0.0), 20.0);
        assert_eq!(row_origin(1000.0, 400.0, 20.0, 0.5), 300.0, "centre = (1000 - 400) / 2");
        assert_eq!(row_origin(1000.0, 400.0, 20.0, 1.0), 580.0);
        assert_eq!(row_origin(1000.0, 400.0, 20.0, 7.0), 580.0, "clamped");
        // A row too long to move: centred.
        assert_eq!(row_origin(400.0, 390.0, 20.0, 0.0), 5.0);
    }

    /// Left / right docks: switching edge slides out and back in on the new edge, the wave follows
    /// the pointer's y, and the along / distance settings move the shelf.
    #[test]
    fn hidden_taskbar_keeps_auto_hide_on_and_leaves_it_alone_otherwise() {
        let mut c = DockCfg { tile: 40.0, max: 60.0, magnify: true, ..Default::default() };
        assert_eq!(icon_px_for(&c, [1.0, 1.6].into_iter()), 96, "magnified, on the sharpest display");
        c.magnify = false;
        assert_eq!(icon_px_for(&c, [1.5].into_iter()), 64, "the tile, never under 64");
        c.max = 400.0;
        c.magnify = true;
        assert_eq!(icon_px_for(&c, [2.0].into_iter()), 256, "never over the shell's largest");
        assert!(taskbar::is_bar(&"Shell_TrayWnd".encode_utf16().collect::<Vec<_>>()) && taskbar::is_bar(&"Shell_SecondaryTrayWnd".encode_utf16().collect::<Vec<_>>()));
        assert!(!taskbar::is_bar(&"Shell_TrayWndX".encode_utf16().collect::<Vec<_>>()), "only the taskbars");
        assert_eq!(taskbar::held(0, Some(0)), Some(1), "turned on while hiding");
        assert_eq!(taskbar::held(2, Some(2)), Some(3), "other state bits kept");
        assert_eq!(taskbar::held(1, Some(0)), None, "already auto-hidden");
        assert_eq!(taskbar::held(0, None), None, "option off: never touched");
    }

    #[test]
    fn magnification_never_overshoots_at_60_or_120_hz() {
        for motion in 0..=4u8 {
            for motion_speed in [0.5, 1.0, 2.0] {
                for mag_speed in [0.5, 1.0, 2.0] {
                    let cfg = DockCfg { motion, motion_speed, mag_speed, ..DockCfg::default() };
                    set_motion(&cfg);
                    for hz in [60.0f32, 120.0] {
                        let mut s = Spring::new(0.0, 0.001);
                        s.to(1.0, grow(&cfg));
                        let mut peak = 0.0f32;
                        for _ in 0..(hz as usize * 2) {
                            s.step(1.0 / hz);
                            peak = peak.max(s.value);
                        }
                        assert!(peak <= 1.0 + 1e-3, "grow overshot to {peak} (motion {motion}, speeds {motion_speed}/{mag_speed}, {hz} Hz)");
                        assert!((s.value - 1.0).abs() < 1e-2, "settles at full size");
                        s.to(0.0, shrink(&cfg));
                        let mut low = 1.0f32;
                        for _ in 0..(hz as usize * 2) {
                            s.step(1.0 / hz);
                            low = low.min(s.value);
                        }
                        assert!(low >= -1e-3, "shrink undershot to {low} (motion {motion}, {hz} Hz)");
                    }
                }
            }
        }
        set_motion(&DockCfg::default());
        // The pointer filter never passes a pointer that sweeps then stops, and lands on it.
        for hz in [60.0f32, 120.0] {
            let mut pm = Spring::new(0.0, 0.05);
            for i in 0..(hz as usize) {
                pm.target = (i as f32 * 8.0).min(200.0);
                ease(&mut pm, smooth_tau(2), 1.0 / hz);
                assert!(pm.value <= pm.target + 1e-3, "{} past {}", pm.value, pm.target);
            }
            assert_eq!(pm.value, 200.0);
            ease(&mut pm, smooth_tau(0), 1.0 / hz);
            assert!(pm.settled());
        }
    }

    /// The whole way round, at real speed: the made-up pointer, the thread that watches it, its
    /// message, the dock, and back.
    #[test]
    fn a_hidden_dock_answers_the_pointer_at_the_edge() {
        unsafe {
            let _ = windows::Win32::System::Ole::OleInitialize(None);
        }
        let mut a = App::new(crate::create_window().expect("window")).expect("app");
        a.anim_ok = true;
        a.store.dock = DockCfg { on: true, seeded: true, hotkey: false, dodge: false, hide_fullscreen: false, ..DockCfg::default() }; // not the desktop's own windows
        a.store.dock.add(0, DockKind::File { path: r"C:\Windows\notepad.exe".into() });
        sync(&mut a);
        // Runs the dock for up to `ms`, or until it is out / away: how long that took.
        fn run(a: &mut App, ms: u64, until: Option<bool>) -> Option<u128> {
            let (t, h, mut m) = (Instant::now(), a.dock.as_ref()?.wins[0].hwnd, MSG::default());
            while t.elapsed().as_millis() < ms as u128 {
                while unsafe { PeekMessageW(&mut m, Some(h), crate::edge::WM_EDGE, crate::edge::WM_EDGE, PM_REMOVE) }.as_bool() {
                    on_msg(a, h, m.message, m.wParam, m.lParam);
                }
                frame(a);
                let d = &a.dock.as_ref()?.wins[0];
                if until.is_some_and(|out| out != d.hidden() && (d.reveal.value - out as u8 as f32).abs() < 0.02) {
                    return Some(t.elapsed().as_millis());
                }
                std::thread::sleep(std::time::Duration::from_millis(4));
            }
            None
        }
        fn win(a: &mut App) -> &mut Dock {
            &mut a.dock.as_mut().unwrap().wins[0]
        }
        let screen = flight::monitor_rect(win(&mut a).mon).unwrap();
        let (corner, middle) = ((screen.left + 3, screen.bottom - 1), ((screen.left + screen.right) / 2, (screen.top + screen.bottom) / 2));
        let hand = crate::edge::test_pointer(middle);
        assert!(run(&mut a, 2000, Some(true)).is_some(), "shows with nothing in its way");
        for (covered, full) in [(true, false), (false, true), (true, true)] {
            set_cover(&mut a, &[(covered, full)]);
            assert!(run(&mut a, 2000, Some(false)).is_some(), "steps aside ({covered} {full})");
            run(&mut a, 60, None);
            assert_eq!(win(&mut a).shown, !full, "no strip over full screen");
            for _ in 0..3 {
                hand.to(corner);
                let t = run(&mut a, 3000, Some(true)).expect("comes out, far from the shelf too");
                assert!(t < 900 && win(&mut a).shown, "out in {t} ms");
                assert_eq!(run(&mut a, 500, Some(false)), None, "stays while the pointer does");
                hand.to(middle);
                let t = run(&mut a, 3000, Some(false)).expect("goes");
                assert!(t < 1000, "gone in {t} ms");
            }
            // In use, it waits; done, it goes by itself.
            hand.to(corner);
            assert!(run(&mut a, 3000, Some(true)).is_some());
            win(&mut a).drop_at = Some((0.0, 0.0));
            hand.to(middle);
            assert_eq!(run(&mut a, 700, Some(false)), None, "something is dragged over it");
            win(&mut a).drop_at = None;
            assert!(run(&mut a, 2000, Some(false)).is_some(), "then it goes");
            // Back for good once nothing is in its way (a video left in place stuck it off screen).
            set_cover(&mut a, &[(false, false)]);
            assert!(win(&mut a).shown && run(&mut a, 2000, Some(true)).is_some(), "back");
            assert_eq!(run(&mut a, 500, Some(false)), None, "and stays");
        }
        // The shortcut brings it out where it hides, until the pointer has been on it.
        set_cover(&mut a, &[(true, false)]);
        assert!(run(&mut a, 2000, Some(false)).is_some());
        let h = win(&mut a).hwnd;
        on_msg(&mut a, h, WM_HOTKEY, WPARAM(HOTKEY_ID as usize), LPARAM(0));
        assert!(run(&mut a, 2000, Some(true)).is_some());
        assert_eq!(run(&mut a, 700, Some(false)), None, "waits for the pointer");
        on_msg(&mut a, h, WM_MOUSELEAVE, WPARAM(0), LPARAM(0));
        assert!(run(&mut a, 2000, Some(false)).is_some(), "visited: away");
        a.store.dock.on = false;
        sync(&mut a);
    }

    #[test]
    fn side_edges_switch_with_a_slide_and_follow_the_position_settings() {
        unsafe {
            let _ = windows::Win32::System::Ole::OleInitialize(None);
        }
        let mut a = App::new(crate::create_window().expect("window")).expect("app");
        a.anim_ok = true;
        let mut cfg = DockCfg { on: true, seeded: true, hotkey: false, dodge: false, ..DockCfg::default() }; // not the desktop's maximized windows
        for p in [r"C:\Windows\notepad.exe", r"C:\Windows\regedit.exe", r"C:\Windows", r"C:\Windows\System32"] {
            let at = cfg.items.len();
            cfg.add(at, DockKind::File { path: p.into() });
        }
        a.store.dock = cfg;
        sync(&mut a);
        let settle = |a: &mut App| {
            for _ in 0..90 {
                frame(a);
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
        };
        settle(&mut a);
        fn win(a: &App) -> &Dock {
            &a.dock.as_ref().unwrap().wins[0]
        }
        assert_eq!(win(&a).edge, 0);
        a.store.dock.edge = 1;
        sync(&mut a);
        assert!(win(&a).moving && win(&a).edge == 0, "slides out of the bottom first");
        settle(&mut a);
        {
            let d = win(&a);
            assert!(!d.moving && d.edge == 1, "then moves to the left edge");
            assert!(d.h > d.w, "a vertical strip: {} × {}", d.w, d.h);
            assert!(d.reveal.value > 0.99, "and slides back in");
            let (l, n) = (&d.lay, d.slots.len());
            assert!((0..n - 1).all(|i| l.x[i] < l.x[i + 1]), "items run top to bottom");
        }
        // Along: start / end; distance from the edge.
        a.store.dock.along = 0.0;
        a.store.dock.gap = 30.0;
        sync(&mut a);
        settle(&mut a);
        let (start, gap) = (win(&a).lay.shelf_m, win(&a).lay.gap);
        assert!(start < 40.0, "along 0 puts the shelf at the top: {start}");
        assert_eq!(gap, 30.0);
        // Spacing: icon cells (not separators) widen by it, so the shelf grows by n × spacing.
        a.store.dock.spacing = 0.0;
        sync(&mut a);
        settle(&mut a);
        let (w0, icons) = (win(&a).lay.shelf_w, win(&a).slots.iter().filter(|s| s.icon_like()).count() as f32);
        a.store.dock.spacing = 12.0;
        sync(&mut a);
        settle(&mut a);
        let grew = win(&a).lay.shelf_w - w0;
        assert!((grew - 12.0 * icons).abs() < 1.0, "shelf grew {grew} for {icons} icons");
        a.store.dock.spacing = 0.0;
        // Icon size and dock size are separate: smaller icons keep the shelf's height (and pack
        // closer); a bigger dock keeps the icons.
        let (h0, w0, i0) = (win(&a).lay.shelf_h, win(&a).lay.shelf_w, win(&a).lay.icon);
        a.store.dock.set_icon(24.0);
        sync(&mut a);
        settle(&mut a);
        let l = &win(&a).lay;
        assert_eq!(l.shelf_h, h0, "the dock keeps its size");
        assert!(l.icon < i0 && l.shelf_w < w0, "smaller icons, shorter row: {} {}", l.icon, l.shelf_w);
        a.store.dock.set_tile(a.store.dock.tile + 16.0);
        sync(&mut a);
        settle(&mut a);
        let l = &win(&a).lay;
        assert!(l.shelf_h > h0 && (l.icon - 24.0).abs() < 0.5, "a bigger dock, same icons: {} {}", l.shelf_h, l.icon);
        (a.store.dock.tile, a.store.dock.icon) = (48.0, 0.0);
        // A maximized app in front hides it; restored or minimized, it comes back.
        set_cover(&mut a, &[(true, false)]);
        settle(&mut a);
        assert!(win(&a).reveal.value < 0.01, "hidden behind a maximized app");
        set_cover(&mut a, &[(false, false)]);
        settle(&mut a);
        assert!(win(&a).reveal.value > 0.99, "back once it isn't");
        a.store.dock.along = 1.0;
        sync(&mut a);
        settle(&mut a);
        let d = win(&a);
        assert!(d.lay.shelf_m + d.lay.shelf_w > d.main_len() - 40.0, "along 1 puts it at the bottom");
        // The pointer's y drives the wave on a side edge.
        let i = 1;
        let m = d.lay.centre(i);
        let r = d.rect(m, 10.0, 0.0, 0.0);
        let (h, lp) = (d.hwnd, LPARAM((((r[1] * d.scale) as isize) << 16) | ((r[0] * d.scale) as isize & 0xffff)));
        on_msg(&mut a, h, WM_MOUSEMOVE, WPARAM(0), lp);
        settle(&mut a);
        assert!(win(&a).lay.s[i] > 1.55, "magnified under the pointer (77 / 48): {}", win(&a).lay.s[i]);
        a.store.dock.on = false;
        sync(&mut a);
    }

    fn items(ids: &[u32]) -> Vec<DockItem> {
        ids.iter().map(|&id| DockItem { id, kind: if id == 9 { DockKind::Separator } else { DockKind::App { app: format!("a{id}") } }, label: None }).collect()
    }

    fn order(v: &[DockItem]) -> Vec<u32> {
        v.iter().map(|i| i.id).collect()
    }

    #[test]
    fn reorder_moves_among_the_shown_items() {
        let mut v = items(&[1, 2, 3, 9, 4]);
        // Drag 1 past 2 and 3: it lands before the separator's neighbour order the row shows.
        assert!(reorder(&mut v, 1, &[2, 3, 9, 4], 2));
        assert_eq!(order(&v), [2, 3, 1, 9, 4]);
        // To the very end.
        assert!(reorder(&mut v, 2, &[3, 1, 9, 4], 4));
        assert_eq!(order(&v), [3, 1, 9, 4, 2]);
        // Same place: no change.
        assert!(!reorder(&mut v, 3, &[1, 9, 4, 2], 0));
        // An item that isn't shown (only-running) keeps its place relative to the others.
        let mut v = items(&[1, 5, 2, 3]);
        assert!(reorder(&mut v, 3, &[1, 2], 1));
        assert_eq!(order(&v), [1, 5, 3, 2]);
    }

    /// The real dock on a hidden window, driven by the messages Windows sends: the wave grows
    /// under the pointer with the icon under it locked in place, collapses on leave, a tile
    /// dragged along the row reorders the items, one dragged off and held is removed, and the
    /// dock stops asking for frames once settled. Store isolated like `app::tests`.
    #[test]
    fn pointer_drives_the_wave_drag_reorders_and_idle_stops_frames() {
        unsafe {
            let _ = windows::Win32::System::Ole::OleInitialize(None);
        }
        let hwnd = crate::create_window().expect("window");
        let mut a = App::new(hwnd).expect("app");
        a.anim_ok = true; // the poof is skipped when Windows animations are off (as on CI)
        let mut cfg = DockCfg { on: true, seeded: true, hotkey: false, dodge: false, ..DockCfg::default() }; // not the desktop's maximized windows
        for (i, k) in [DockKind::File { path: r"C:\Windows\notepad.exe".into() }, DockKind::Spacer { w: 0.5 }, DockKind::File { path: r"C:\Windows\regedit.exe".into() }, DockKind::Separator, DockKind::File { path: r"C:\Windows".into() }, DockKind::File { path: r"C:\Windows\System32".into() }].into_iter().enumerate() {
            cfg.items.push(DockItem { id: i as u32 + 1, kind: k, label: None });
        }
        cfg.next_id = 7;
        // The Smooth wave with its focal lock (Elastic, the default, is tested in geom).
        (cfg.mag_style, cfg.max) = (0, 96.0);
        a.store.dock = cfg;
        sync(&mut a);
        let settle = |a: &mut App| {
            for _ in 0..90 {
                frame(a);
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
        };
        settle(&mut a);
        fn win(a: &App) -> &Dock {
            &a.dock.as_ref().unwrap().wins[0]
        }
        // A pointer message at axis point (m, c) of the first dock window.
        fn send(a: &mut App, msg: u32, wp: usize, m: f32, c: f32) {
            let d = win(a);
            let r = d.rect(m, c, 0.0, 0.0);
            let (px, py) = ((r[0] * d.scale) as isize, (r[1] * d.scale) as isize);
            let h = d.hwnd;
            on_msg(a, h, msg, WPARAM(wp), LPARAM((py << 16) | (px & 0xffff)));
        }
        let n = a.store.dock.items.len();
        assert!(win(&a).slots.len() >= n, "every item is a slot");
        assert!(win(&a).lay.s.iter().all(|&s| (s - 1.0).abs() < 1e-3), "at rest nothing is magnified");
        assert!(!needs_frame(&a), "settled dock asks for no frames (0 % CPU idle)");
        assert_eq!(win(&a).slots.iter().find(|s| s.key == "i5").map(|s| s.kind), Some(SlotKind::Folder));
        let dh = win(&a).hwnd;
        // Pointer over the third icon, a little right of its centre.
        let i3 = win(&a).slots.iter().position(|s| s.key == "i3").unwrap();
        let m = win(&a).lay.x[i3] + win(&a).lay.w[i3] * 0.6;
        send(&mut a, WM_MOUSEMOVE, 0, m, 10.0);
        settle(&mut a);
        {
            let d = win(&a);
            let i = d.slots.iter().position(|s| s.key == "i3").unwrap();
            assert_eq!(d.hot.as_deref(), Some("i3"), "hover label follows the icon under the pointer");
            assert!(d.lay.s[i] > 1.8, "icon under the pointer grows to ~M/T: {}", d.lay.s[i]);
            let now = d.lay.x[i] + d.lay.w[i] * 0.6;
            assert!((now - m).abs() < d.lay.w[i] * 0.02, "focal point drifted {m} → {now}"); // under 2 % of the icon
            let sep = d.slots.iter().position(|s| s.key == "i4").unwrap();
            assert!((d.lay.s[sep] - 1.0).abs() < 1e-6, "separators never magnify");
        }
        on_msg(&mut a, dh, WM_MOUSELEAVE, WPARAM(0), LPARAM(0));
        settle(&mut a);
        assert!(win(&a).lay.s.iter().all(|&s| (s - 1.0).abs() < 1e-3), "wave collapses on leave");
        assert!(win(&a).hot.is_none());
        assert!(!needs_frame(&a), "and the dock goes idle again");

        // Drag the first tile past the third: the items reorder (and are saved).
        let (x1, x_end) = {
            let d = win(&a);
            let i1 = d.slots.iter().position(|s| s.key == "i1").unwrap();
            let i3 = d.slots.iter().position(|s| s.key == "i3").unwrap();
            (d.lay.centre(i1), d.lay.x[i3] + d.lay.w[i3] * 0.9)
        };
        a.store.dock.magnify = false; // keep the row still so positions are easy to reason about
        send(&mut a, WM_LBUTTONDOWN, 1, x1, 10.0);
        for k in 1..=10 {
            let m = x1 + (x_end - x1) * k as f32 / 10.0;
            send(&mut a, WM_MOUSEMOVE, 1, m, 10.0);
            frame(&mut a);
        }
        send(&mut a, WM_LBUTTONUP, 0, x_end, 10.0);
        let ids: Vec<u32> = a.store.dock.items.iter().map(|i| i.id).collect();
        assert_eq!(&ids[..3], &[2, 3, 1], "dragged past two neighbours: {ids:?}");
        settle(&mut a);

        // Drag a tile well above the shelf, hold, let go: removed, in a poof.
        let x6 = { let d = win(&a); d.lay.centre(d.slots.iter().position(|s| s.key == "i6").unwrap()) };
        let up = win(&a).lay.gap + win(&a).lay.shelf_h + win(&a).lay.t * 1.6;
        send(&mut a, WM_LBUTTONDOWN, 1, x6, 10.0);
        send(&mut a, WM_MOUSEMOVE, 1, x6, 40.0);
        send(&mut a, WM_MOUSEMOVE, 1, x6, up);
        std::thread::sleep(std::time::Duration::from_millis(380));
        send(&mut a, WM_MOUSEMOVE, 1, x6, up);
        frame(&mut a);
        assert!(win(&a).lay.ghost.is_some_and(|g| g.remove), "held away from the shelf: about to be removed");
        send(&mut a, WM_LBUTTONUP, 0, x6, up);
        assert!(!a.store.dock.items.iter().any(|i| i.id == 6), "removed");
        assert_eq!(win(&a).poofs.len(), 1, "with a poof");
        settle(&mut a);
        assert!(!needs_frame(&a), "idle after the poof");

        // Menu commands: move left, add a separator.
        let ids: Vec<u32> = a.store.dock.items.iter().map(|i| i.id).collect();
        menu_cmd(&mut a, 0, "i3", M_LEFT);
        let after: Vec<u32> = a.store.dock.items.iter().map(|i| i.id).collect();
        assert_eq!(after[0], 3, "Move left from {ids:?} gave {after:?}");
        menu_cmd(&mut a, 0, "", M_ADD_SEP);
        assert_eq!(a.store.dock.items.last().map(|i| &i.kind), Some(&DockKind::Separator));

        // Turning it off destroys the windows.
        a.store.dock.on = false;
        sync(&mut a);
        assert!(a.dock.is_none());
    }

    /// An app's right-click menu carries its own jump list, as on the taskbar (Brave's "New
    /// private window"). Uses this PC's real jump lists, read only; skipped where Brave never ran.
    #[test]
    fn app_menus_carry_the_apps_jump_list() {
        unsafe {
            let _ = windows::Win32::System::Ole::OleInitialize(None);
        }
        if jumplist::for_app(&["Brave".into()], None).is_empty() {
            return;
        }
        let mut a = App::new(crate::create_window().expect("window")).expect("app");
        let mut cfg = DockCfg { on: true, seeded: true, hotkey: false, dodge: false, ..DockCfg::default() };
        cfg.add(0, DockKind::App { app: "Brave".into() });
        a.store.dock = cfg;
        sync(&mut a);
        let key = a.dock.as_ref().unwrap().wins[0].slots[0].key.clone();
        let labels: Vec<String> = menu_for(&mut a, 0, &key).into_iter().filter_map(|e| if let Entry::Item { label, .. } = e { Some(label) } else { None }).collect();
        assert!(labels.iter().any(|l| l == "New private window"), "{labels:?}");
        assert!(labels.iter().any(|l| l == "Tasks"), "a heading over them");
        let i = a.dock.as_ref().unwrap().jump.iter().position(|t| t.title == "New private window").unwrap();
        assert!(a.dock.as_ref().unwrap().jump[i].args.contains("--incognito"), "the task Brave asked for");
        a.store.dock.on = false;
        sync(&mut a);
    }

    /// Windows says a window is closing while it still exists (and apps that close to the tray
    /// hide theirs a moment later): its icon and dot go at once, not at the next shell event.
    /// The real path, not `on_shell` called by hand: Windows' shell posts "SHELLHOOK" messages to
    /// the dock, which must know that message's id (it was never stored, so a closed app's icon
    /// and dot stayed until something else made the dock look again).
    #[test]
    #[ignore = "opens a small window off screen and waits for the shell's own messages"]
    fn native_the_shell_tells_the_dock_when_a_window_opens_and_closes() {
        unsafe {
            let _ = windows::Win32::System::Ole::OleInitialize(None);
        }
        let mut a = App::new(crate::create_window().expect("window")).expect("app");
        a.store.dock = DockCfg { on: true, seeded: true, hotkey: false, dodge: false, ..DockCfg::default() };
        sync(&mut a);
        assert_ne!(a.dock.as_ref().unwrap().shellhook, 0, "the SHELLHOOK message id is known");
        let dock = a.dock.as_ref().unwrap().wins[0].hwnd;
        let h = unsafe {
            CreateWindowExW(Default::default(), w!("STATIC"), w!("Piko shell hook test"), WS_OVERLAPPEDWINDOW | WS_VISIBLE, -32000, -32000, 300, 200, None, None, None, None).unwrap()
        };
        let has = |a: &App| a.dock.as_ref().unwrap().wins[0].slots.iter().any(|s| s.windows.contains(&h));
        // Only the shell's messages, through the dock's own window procedure; no rescans.
        let pump_until = |a: &mut App, want: bool, what: &str| {
            let t = Instant::now();
            loop {
                let mut m = MSG::default();
                while unsafe { PeekMessageW(&mut m, Some(dock), 0, 0, PM_REMOVE) }.as_bool() {
                    let sh = a.dock.as_ref().unwrap().shellhook;
                    if m.message == sh {
                        on_msg(a, dock, m.message, m.wParam, m.lParam);
                    }
                }
                if has(a) == want {
                    return t.elapsed();
                }
                assert!(t.elapsed() < std::time::Duration::from_secs(3), "{what}");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let opened = pump_until(&mut a, true, "the shell said the window opened");
        unsafe {
            let _ = DestroyWindow(h);
        }
        let closed = pump_until(&mut a, false, "the shell said it closed");
        println!("dock knew of the window {opened:?} after it opened, {closed:?} after it closed");
        assert!(closed < std::time::Duration::from_millis(300), "gone at once: {closed:?}");
        a.store.dock.on = false;
        sync(&mut a);
    }

    #[test]
    fn a_closing_window_leaves_the_dock_at_once() {
        unsafe {
            let _ = windows::Win32::System::Ole::OleInitialize(None);
        }
        let mut a = App::new(crate::create_window().expect("window")).expect("app");
        a.store.dock = DockCfg { on: true, seeded: true, hotkey: false, dodge: false, ..DockCfg::default() };
        sync(&mut a);
        unsafe extern "system" fn def(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            unsafe { DefWindowProcW(h, m, wp, lp) }
        }
        let h = unsafe {
            let inst = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap();
            let wc = WNDCLASSW { lpfnWndProc: Some(def), hInstance: inst.into(), lpszClassName: w!("PikoClosingTest"), ..Default::default() };
            RegisterClassW(&wc);
            // Off screen: a real app window to the dock, out of the user's way.
            CreateWindowExW(Default::default(), w!("PikoClosingTest"), w!("closing test"), WS_OVERLAPPEDWINDOW | WS_VISIBLE, -32000, -32000, 300, 200, None, None, Some(inst.into()), None).unwrap()
        };
        let has = |a: &App| a.dock.as_ref().unwrap().wins[0].slots.iter().any(|s| s.windows.contains(&h));
        on_shell(&mut a, HSHELL_WINDOWCREATED, h);
        assert!(has(&a), "the new window shows");
        on_shell(&mut a, HSHELL_WINDOWDESTROYED, h);
        assert!(!has(&a), "gone while the window still exists");
        unsafe {
            let _ = ShowWindow(h, SW_HIDE); // closed to the tray: hidden, not destroyed
        }
        refresh(&mut a);
        assert!(!has(&a), "a hidden window doesn't come back");
        unsafe {
            let _ = DestroyWindow(h);
        }
        a.store.dock.on = false;
        sync(&mut a);
    }
}
