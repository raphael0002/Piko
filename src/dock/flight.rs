// Adapted from Muelle (https://github.com/crafter-station/Muelle, commit c7ab0b7),
// Copyright (c) 2026 Muelle contributors, used under the MIT License (the same terms as LICENSE).
//! Genie: a window is sucked into its dock icon when it is minimized, and flies back out when it
//! is restored from the dock.
//!
//! Adapted from Muelle's genie (`apps/dock/src/flight.rs`, `crates/muelle-core/src/genie.rs`;
//! MIT, © 2026 Muelle contributors — see THIRD_PARTY_NOTICES.md).
//!
//! Windows cannot bend another app's window, Windows 11 ignores the shell's minimize-target hint,
//! and a minimized window can no longer be copied from the screen. So:
//!
//! 1. Windows' own minimize animation is switched off ahead of time for every window on the dock
//!    (`calm`): it starts before anyone hears of the minimize and cannot be cancelled.
//! 2. When a window starts minimizing it has already vanished. A live DWM thumbnail goes up at
//!    once exactly where it was (the stand-in), so nothing changes on screen.
//! 3. A worker copies that rectangle of the screen (30–80 ms of GDI, whatever the size).
//! 4. The copy becomes one composition surface shared by thin strips. Each strip's offset and
//!    scale are expressions of two shared values, `bend` and `shift`, and only those two are
//!    animated: the compositor flies the whole thing on its own thread at the display's rate.
//!    (Placing ~300 strips from the UI thread every frame skipped every other refresh.)
//! 5. The stand-in stays two more frames under the strips: DWM drops a thumbnail on the very next
//!    frame but composition commits later, and removing it at once flashed the desktop.
//!
//! To restore, the strips play backwards from a half-size copy kept while the window is
//! minimized; the real window is restored underneath when they reach full size, and a
//! full-resolution copy (PNG, unpacked on a worker during the flight) covers it for a moment
//! while it repaints.
//!
//! A dock at the left or right edge runs the same maths in a frame turned a quarter (`Turn`).
//!
//! Piko's own additions: a window whose animation cannot be switched off (an elevated app) is
//! never flown, or two animations would play; a window whose placement changed while minimized
//! just comes back; the overlay spans the window's display and the dock's, so a window on another
//! display still flies to the dock; kept copies are capped by memory, not only by count.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{h, w, Interface, BOOL, HSTRING};
use windows::Foundation::TimeSpan;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{CompositionPropertySet, CompositionStretch, Compositor, ContainerVisual};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmSetWindowAttribute, DwmUnregisterThumbnail, DwmUpdateThumbnailProperties, DWMWA_TRANSITIONS_FORCEDISABLED, DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY,
    DWM_TNP_RECTDESTINATION, DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE,
};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::{Matrix3x2, Matrix4x4, Vector2, Vector3};

type Result<T> = windows::core::Result<T>;

// ---------------- the curves (pure maths) ----------------

/// Screen rectangle by its edges.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Edges {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

/// The window flows "down" into the slot: both in the genie's own frame (see `Turn`).
/// `scale`: the Scale effect instead — the window shrinks whole, straight into the slot.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Genie {
    window: Edges,
    slot: Edges,
    scale: bool,
}

/// The side edges finish bending at this fraction of the animation.
const BEND_END: f32 = 0.5;
/// The image starts sliding at this fraction.
const SLIDE_START: f32 = 0.15;

fn smoothstep(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

impl Genie {
    /// How far the side edges have bent toward the slot at time `t` (0..=1).
    fn bend(t: f32) -> f32 {
        smoothstep(t / BEND_END)
    }

    /// How far the image has slid into the slot at time `t` (0..=1): accelerating, like
    /// something being pulled in.
    fn slide(t: f32) -> f32 {
        let x = ((t - SLIDE_START) / (1.0 - SLIDE_START)).clamp(0.0, 1.0);
        x * x
    }
}

/// `Genie::frame` on the CPU: what the compositor's expressions in `bind` compute, kept for the
/// tests that pin the shape of the funnel down.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Strip {
    source_top: f32,
    source_bottom: f32,
    /// `None` once the strip has entered the slot.
    target: Option<Edges>,
}

#[cfg(test)]
impl Genie {
    fn sides(&self, y: f32, bend: f32) -> (f32, f32) {
        let span = self.slot.top - self.window.top;
        let along = if span > 0.0 { ((y - self.window.top) / span).clamp(0.0, 1.0) } else { 1.0 };
        let curve = (1.0 - (std::f32::consts::PI * along).cos()) / 2.0 * bend;
        (self.window.left + (self.slot.left - self.window.left) * curve, self.window.right + (self.slot.right - self.window.right) * curve)
    }

    fn frame(&self, t: f32, strips: &mut [Strip]) {
        let count = strips.len().max(1) as f32;
        let height = self.window.bottom - self.window.top;
        let bend = Self::bend(t);
        let shift = Self::slide(t) * (self.slot.bottom - self.window.top).max(0.0);
        for (index, strip) in strips.iter_mut().enumerate() {
            let source_top = index as f32 / count;
            let source_bottom = (index + 1) as f32 / count;
            let top = self.window.top + source_top * height + shift;
            let bottom = (self.window.top + source_bottom * height + shift).min(self.slot.bottom);
            strip.source_top = source_top;
            strip.source_bottom = source_bottom;
            strip.target = (top < self.slot.bottom).then(|| {
                let (left, right) = self.sides((top + bottom) / 2.0, bend);
                Edges { left, top, right, bottom }
            });
        }
    }
}

// ---------------- pixels ----------------

/// Opaque BGRA pixels, top row first.
#[derive(Clone, Debug, PartialEq)]
pub struct Px {
    pub w: u32,
    pub h: u32,
    pub bgra: Vec<u8>,
}

/// Averages each 2×2 block of pixels into one.
fn halved(image: &Px) -> Px {
    let (w, h) = ((image.w / 2).max(1), (image.h / 2).max(1));
    let stride = image.w as usize * 4;
    let mut bgra = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h as usize {
        // The last row or column of a one-pixel-wide image pairs with itself.
        let upper = (y * 2).min(image.h as usize - 1) * stride;
        let lower = (y * 2 + 1).min(image.h as usize - 1) * stride;
        for x in 0..w as usize {
            let left = (x * 2).min(image.w as usize - 1) * 4;
            let right = (x * 2 + 1).min(image.w as usize - 1) * 4;
            for c in 0..4 {
                let sum = u16::from(image.bgra[upper + left + c]) + u16::from(image.bgra[upper + right + c]) + u16::from(image.bgra[lower + left + c]) + u16::from(image.bgra[lower + right + c]);
                bgra.push((sum / 4) as u8);
            }
        }
    }
    Px { w, h, bgra }
}

/// The screen inside `r` (physical pixels), opaque.
/// `layered`: windows drawn with `UpdateLayeredWindow` show in the copy too (`CAPTUREBLT`, which
/// can make the pointer flicker, so only when needed).
fn capture(r: RECT, layered: bool) -> Option<Px> {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || h <= 0 {
        return None;
    }
    let mut bgra = crate::ocr::grab_with(r.left, r.top, w, h, layered)?;
    // GDI leaves the alpha byte undefined; the compositor would treat it as transparency.
    bgra.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 255);
    Some(Px { w: w as u32, h: h as u32, bgra })
}

// ---------------- the frame on a side dock ----------------

/// The genie's frame on a dock at the left or right edge: the overlay (`width` × `height` screen
/// pixels) turned a quarter, so the window flows toward the dock as it flows down to a bottom
/// dock. A pure rotation, never a mirror, so the copy's pixels stay as they were.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Turn {
    /// 0 bottom, 1 left, 2 right (as `DockCfg::edge`).
    edge: u8,
    width: f32,
    height: f32,
}

impl Turn {
    fn new(edge: u8, screen: RECT) -> Self {
        Self { edge, width: (screen.right - screen.left) as f32, height: (screen.bottom - screen.top) as f32 }
    }

    fn side(self) -> bool {
        self.edge == 1 || self.edge == 2
    }

    /// The frame's size: the overlay's, turned on the sides.
    fn size(self) -> (f32, f32) {
        if self.side() {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }

    /// Overlay-local edges in the frame.
    fn edges(self, local: Edges) -> Edges {
        match self.edge {
            // Frame x runs down the screen, frame y toward the left edge.
            1 => Edges { left: local.top, right: local.bottom, top: self.width - local.right, bottom: self.width - local.left },
            // Frame x runs up the screen, frame y toward the right edge.
            2 => Edges { left: self.height - local.bottom, right: self.height - local.top, top: local.left, bottom: local.right },
            _ => local,
        }
    }

    /// The frame shown in the overlay (row vectors, as Composition).
    fn matrix(self) -> Option<Matrix4x4> {
        let (m11, m12, m21, m22, m41, m42) = match self.edge {
            1 => (0.0, 1.0, -1.0, 0.0, self.width, 0.0),
            2 => (0.0, -1.0, 1.0, 0.0, 0.0, self.height),
            _ => return None,
        };
        Some(Matrix4x4 { M11: m11, M12: m12, M21: m21, M22: m22, M33: 1.0, M41: m41, M42: m42, M44: 1.0, ..Default::default() })
    }

    /// Turns the overlay's root into the frame. Its size becomes the frame's, or the clip at the
    /// slot would cut the turned strips off.
    fn apply(self, root: &ContainerVisual) -> Result<()> {
        if let Some(m) = self.matrix() {
            let (w, h) = self.size();
            root.SetRelativeSizeAdjustment(Vector2 { X: 0.0, Y: 0.0 })?;
            root.SetSize(Vector2 { X: w, Y: h })?;
            root.SetTransformMatrix(m)?;
        }
        Ok(())
    }

    /// A copy of the window as it reads in the frame.
    fn image(self, image: Px) -> Px {
        if !self.side() {
            return image;
        }
        let (w, h) = (image.w as usize, image.h as usize);
        let mut bgra = vec![0u8; w * h * 4];
        // In the frame the image is `h` wide and `w` tall.
        for fy in 0..w {
            for fx in 0..h {
                let (x, y) = if self.edge == 1 { (w - 1 - fy, fx) } else { (fy, h - 1 - fx) };
                let from = (y * w + x) * 4;
                let to = (fy * h + fx) * 4;
                bgra[to..to + 4].copy_from_slice(&image.bgra[from..from + 4]);
            }
        }
        Px { w: image.h, h: image.w, bgra }
    }
}

// ---------------- the windows the genie may fly ----------------

/// Windows whose own transitions Piko switched off. A `Mutex`, not a thread-local, so the panic
/// hook can give them back.
static CALMED: Mutex<Vec<isize>> = Mutex::new(Vec::new());

thread_local! {
    /// Windows whose transitions could not be switched off (elevated apps): never flown.
    static STUBBORN: RefCell<HashSet<isize>> = RefCell::new(HashSet::new());
    /// Where each window last was on screen while neither minimized nor maximized: a window that
    /// starts minimizing is already at -32000, and Windows keeps a snapped window's pre-snap
    /// rectangle as its "normal" one.
    static RECTS: RefCell<HashMap<isize, RECT>> = RefCell::new(HashMap::new());
    /// Copies of minimized windows, oldest first, to fly them back out.
    static SNAPS: RefCell<Vec<(isize, Snapshot)>> = const { RefCell::new(Vec::new()) };
    /// When each window was first seen shown (see `calm`).
    static SEEN: RefCell<HashMap<isize, Instant>> = RefCell::new(HashMap::new());
}

/// How long a newly shown window keeps its transitions: Windows' open animation takes ~250 ms.
const OPENING: Duration = Duration::from_millis(350);

/// Turns a window's DWM transitions (minimize, maximize, restore, close animations) on or off.
/// Works across processes; `false` if Windows refused.
fn transitions(h: HWND, on: bool) -> bool {
    let off = BOOL::from(!on);
    unsafe { DwmSetWindowAttribute(h, DWMWA_TRANSITIONS_FORCEDISABLED, &off as *const BOOL as *const _, std::mem::size_of::<BOOL>() as u32).is_ok() }
}

fn alive(h: isize) -> bool {
    unsafe { IsWindow(Some(HWND(h as *mut _))).as_bool() }
}

/// Switches Windows' own transitions off for the dock's `windows`, so the genie is their only
/// minimize animation. They lose Windows' maximize and close animations with it (Muelle's trade);
/// Piko plays its own close (`closed`), and a window only just shown is left alone until Windows'
/// open animation has played (switching transitions off cuts it short). `true` if some were left
/// for later: look again in a moment.
pub fn calm(windows: &[HWND]) -> bool {
    let Ok(mut calmed) = CALMED.lock() else { return false };
    calmed.retain(|&h| alive(h));
    STUBBORN.with(|s| s.borrow_mut().retain(|&h| alive(h)));
    let now = Instant::now();
    SEEN.with(|s| s.borrow_mut().retain(|&h, _| alive(h)));
    let mut later = false;
    for h in windows {
        let k = h.0 as isize;
        if calmed.contains(&k) || STUBBORN.with(|s| s.borrow().contains(&k)) {
            continue;
        }
        let first = SEEN.with(|s| *s.borrow_mut().entry(k).or_insert(now));
        if now.duration_since(first) < OPENING {
            later = true;
            continue;
        }
        if transitions(*h, false) {
            calmed.push(k);
        } else {
            STUBBORN.with(|s| s.borrow_mut().insert(k));
        }
    }
    later
}

/// Gives one window its transitions back (it is restored without the genie).
pub fn uncalm(h: HWND) {
    let k = h.0 as isize;
    // Its own animations would show its copy behind it.
    let _ = FACE.try_with(|f| f.try_borrow_mut().map(|mut f| f.take_if(|f| f.hwnd == k)));
    if let Ok(mut calmed) = CALMED.lock() {
        if let Some(i) = calmed.iter().position(|&c| c == k) {
            calmed.swap_remove(i);
            transitions(h, true);
        }
    }
}

/// Every calmed window gets its transitions back: the genie or the dock went off, or Piko quits.
/// `try_lock`: also called from the panic hook, which must never block.
pub fn release_all() {
    if let Ok(mut calmed) = CALMED.try_lock() {
        for h in calmed.drain(..) {
            transitions(HWND(h as *mut _), true);
        }
    }
    let _ = SNAPS.try_with(|s| s.try_borrow_mut().map(|mut s| s.clear()));
    let _ = FACE.try_with(|f| f.try_borrow_mut().map(|mut f| f.take()));
    let _ = MINIMIZING.try_with(|m| m.try_borrow_mut().map(|mut m| m.take()));
    drop_spare();
}

/// From the watchdog, after Piko died without cleaning up: every app window gets its own
/// animations back (the switch outlives the process that set it).
/// ponytail: also re-enables a window that switched its own transitions off, which nothing
/// common does; a list of calmed windows in a file would avoid it if that ever matters.
pub fn release_everywhere() {
    unsafe extern "system" fn each(h: HWND, _: LPARAM) -> BOOL {
        if crate::dock::apps::is_app_window(h) {
            transitions(h, true);
        }
        true.into()
    }
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(0));
    }
}

/// The genie can fly this window (its own animation is off).
/// Window `h`'s close copy is ready (or on its way).
pub fn has_face(h: HWND) -> bool {
    let k = h.0 as isize;
    FACE.with(|f| f.borrow().as_ref().is_some_and(|f| f.hwnd == k)) || SHOT.with(|s| s.borrow().as_ref().is_some_and(|s| s.hwnd == k))
}

pub fn flies(h: HWND) -> bool {
    CALMED.lock().is_ok_and(|c| c.contains(&(h.0 as isize)))
}

/// Notes where `h` is on screen (a maximized window forgets it: its rectangle comes from the work
/// area, and a stale one could be taken after it is un-maximized).
pub fn remember(h: HWND) {
    let k = h.0 as isize;
    unsafe {
        if IsIconic(h).as_bool() {
            return;
        }
        if IsZoomed(h).as_bool() {
            let _ = RECTS.try_with(|m| m.try_borrow_mut().map(|mut m| m.remove(&k)));
            return;
        }
        let mut r = RECT::default();
        if GetWindowRect(h, &mut r).is_ok() && r.left > -30_000 && r.right > r.left && r.bottom > r.top {
            let _ = RECTS.try_with(|m| m.try_borrow_mut().map(|mut m| m.insert(k, r)));
        }
    }
}

/// Drops what is kept for windows that are gone (or no longer minimized).
pub fn prune() {
    RECTS.with(|m| m.borrow_mut().retain(|&h, _| alive(h)));
    SNAPS.with(|s| s.borrow_mut().retain(|(h, _)| alive(*h) && unsafe { IsIconic(HWND(*h as *mut _)).as_bool() }));
}

fn monitor_info(m: HMONITOR) -> Option<MONITORINFO> {
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe { GetMonitorInfoW(m, &mut info).as_bool().then_some(info) }
}

/// The whole display `m` covers (screen pixels).
pub fn monitor_rect(m: HMONITOR) -> Option<RECT> {
    monitor_info(m).map(|i| i.rcMonitor)
}

/// The window's restored ("normal") position and whether it comes back maximized.
fn placement(h: HWND) -> Option<(RECT, bool)> {
    let mut p = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    unsafe { GetWindowPlacement(h, &mut p) }.ok()?;
    Some((p.rcNormalPosition, p.flags.0 & WPF_RESTORETOMAXIMIZED.0 != 0))
}

/// Where a window that has just started minimizing was on screen, which it no longer says itself.
/// Returns the whole window, invisible resize borders included (where its live thumbnail goes),
/// and the part that showed (what the genie copies and flies).
pub fn rect_before_minimize(h: HWND) -> Option<(RECT, RECT)> {
    let (normal, maxed) = placement(h)?;
    if !maxed {
        let r = RECTS.with(|m| m.borrow().get(&(h.0 as isize)).copied()).or_else(|| {
            // Placement is in workspace coordinates: the primary display's work area's origin.
            let work = monitor_info(unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) })?;
            let (dx, dy) = (work.rcWork.left - work.rcMonitor.left, work.rcWork.top - work.rcMonitor.top);
            let r = RECT { left: normal.left + dx, top: normal.top + dy, right: normal.right + dx, bottom: normal.bottom + dy };
            (r.right > r.left && r.bottom > r.top).then_some(r)
        })?;
        return Some((r, r));
    }
    // A maximized window fills its display's work area, its borders past the edges. (For a
    // minimized window, MonitorFromWindow uses where it was.)
    let work = monitor_info(unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) })?.rcWork;
    let border = unsafe {
        if GetWindowLongW(h, GWL_STYLE) as u32 & WS_THICKFRAME.0 != 0 {
            let dpi = GetDpiForWindow(h);
            GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
        } else {
            0
        }
    };
    let whole = RECT { left: work.left - border, top: work.top - border, right: work.right + border, bottom: work.bottom + border };
    Some((whole, work))
}

// ---------------- kept copies ----------------

/// At most this many minimized windows keep a copy…
const MAX_SNAPS: usize = 6;
/// …and all of them together at most this many bytes (a 4K window's half copy is ~8 MB).
const SNAP_BUDGET: usize = 32 << 20;

/// What a minimized window looked like, to fly it back out of the dock. Half the resolution each
/// way: a quarter of the memory, and the softness does not show in a half-second flight.
pub struct Snapshot {
    /// Turned for the dock's edge at the time (see `Turn`).
    image: Px,
    /// Where the window was, in screen pixels.
    window: RECT,
    edge: u8,
    /// Its placement when it was minimized: if that changed, it no longer comes back here.
    placed: Option<(RECT, bool)>,
    /// The full-resolution copy as PNG, for the restore's last frame (it stays up, still, while
    /// the real window repaints, and the half copy looked blurry). `None` if not ready in time.
    sharp: Option<Arc<[u8]>>,
}

impl Snapshot {
    fn bytes(&self) -> usize {
        self.image.bgra.len() + self.sharp.as_ref().map_or(0, |s| s.len())
    }

    /// Width over height of the window.
    pub fn aspect(&self) -> f32 {
        let r = self.window;
        (r.right - r.left) as f32 / (r.bottom - r.top).max(1) as f32
    }

    pub fn window(&self) -> RECT {
        self.window
    }
}

fn keep(h: HWND, snap: Snapshot) {
    let k = h.0 as isize;
    SNAPS.with(|s| {
        let mut s = s.borrow_mut();
        s.retain(|(o, _)| *o != k);
        s.push((k, snap));
        while s.len() > MAX_SNAPS || (s.len() > 1 && s.iter().map(|(_, x)| x.bytes()).sum::<usize>() > SNAP_BUDGET) {
            s.remove(0);
        }
    });
}

/// `h` was minimized with the genie and can fly back out.
pub fn has_snapshot(h: HWND) -> bool {
    SNAPS.with(|s| s.borrow().iter().any(|(o, _)| *o == h.0 as isize))
}

/// The window came back some other way (Alt+Tab, the app itself): its copy is stale.
pub fn forget(h: HWND) {
    SNAPS.with(|s| s.borrow_mut().retain(|(o, _)| *o != h.0 as isize));
}

/// The window's copy, taken out of the store, if it still comes back where it was minimized.
pub fn snapshot_for_restore(h: HWND) -> Option<Snapshot> {
    let snap = SNAPS.with(|s| {
        let mut s = s.borrow_mut();
        let i = s.iter().position(|(o, _)| *o == h.0 as isize)?;
        Some(s.remove(i).1)
    })?;
    (snap.placed.is_some() && placement(h) == snap.placed).then_some(snap)
}

/// `image` as PNG (lossless; the pixels are opaque, so straight and premultiplied agree).
fn pack(image: &Px) -> Option<Arc<[u8]>> {
    crate::sys::png_bytes(image.w, image.h, &image.bgra).map(Into::into)
}

/// Unpacks a PNG from `pack` on a worker; the pixels (or `None`) arrive on the receiver.
fn unpack_later(bytes: Arc<[u8]>) -> Option<Receiver<Option<Px>>> {
    let (tx, rx) = channel();
    std::thread::Builder::new()
        .name("piko-genie-copy".into())
        .spawn(move || {
            crate::sys::com_mta();
            let px = crate::sys::decode_largest(&bytes, u32::MAX).map(|(_, _, (w, h, bgra))| Px { w, h, bgra });
            let _ = tx.send(px);
        })
        .ok()?;
    Some(rx)
}

// ---------------- the flight ----------------

/// Screen rows per strip: the funnel's edge steps by at most a few pixels.
const STRIP_ROWS: u32 = 3;
const MAX_STRIPS: u32 = 400;
/// Samples of the bend and slide curves handed to the compositor, which interpolates between them.
const KEYFRAMES: u32 = 30;
/// Extra source rows each strip draws below itself: strips sit at fractional positions while they
/// fly, and overlapping the next one (same pixels) leaves no seam between their edges.
const OVERLAP_ROWS: f32 = 1.0;
/// Frames the strips and the stand-in overlap before the stand-in goes.
const HANDOVER_FRAMES: u32 = 2;
/// How long the last frame of a restore stays up so the real window has repainted underneath
/// (a maximized File Explorer shows blank for ~150 ms after its restore).
const SETTLE: Duration = Duration::from_millis(250);
/// Abandon a stalled screen copy instead of keeping its overlay and frame loop alive.
const CAPTURE_TIMEOUT: Duration = Duration::from_millis(750);
const FLIGHT_TIMEOUT: Duration = Duration::from_secs(2);
static CAPTURE_BUSY: AtomicBool = AtomicBool::new(false);

/// One screen copy at a time: a timed-out GDI call cannot be cancelled, so a stalled worker keeps
/// its permit until it really ends.
struct CapturePermit;

impl CapturePermit {
    fn acquire() -> Option<Self> {
        CAPTURE_BUSY.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).ok().map(|_| Self)
    }
}

impl Drop for CapturePermit {
    fn drop(&mut self) {
        CAPTURE_BUSY.store(false, Ordering::Release);
    }
}

/// Where a flight is shown: the screen area its overlay covers, the dock's edge, and the dock
/// window the overlay goes right under (a window flying into its icon passes behind the glass).
pub struct Place {
    pub screen: RECT,
    pub edge: u8,
    pub behind: HWND,
    /// The Scale effect instead of the genie.
    pub scale: bool,
}

struct Captured {
    image: Px,
    restore: Px,
}

enum Phase {
    /// The stand-in thumbnail is on screen while a worker copies the screen.
    Standing { thumb: isize, shot: Receiver<Option<Captured>> },
    Flying {
        start: Instant,
        /// Kept alive: the strips' animations read it.
        _drive: CompositionPropertySet,
        /// A minimize's stand-in and the frames it has overlapped the strips.
        stand_in: Option<(isize, u32)>,
    },
    /// A restore has reached full size and waits for the real window.
    Settling { until: Instant },
}

pub struct Flight {
    /// The window being minimized or restored.
    pub hwnd: HWND,
    created: Instant,
    seconds: f32,
    /// The window in front when the flight began: a restore that loses the foreground to another
    /// app is stale and must not steal it back.
    foreground: HWND,
    overlay: HWND,
    /// The window under the overlay that shows a minimize's stand-in.
    stand: Option<HWND>,
    comp: Compositor,
    /// Kept alive: it owns the overlay's visual tree.
    _target: DesktopWindowTarget,
    root: ContainerVisual,
    turn: Turn,
    /// The window's on-screen rectangle (what was copied).
    source: RECT,
    genie: Genie,
    phase: Phase,
    restoring: bool,
    /// The real window still has to be restored (restores only).
    restore_pending: bool,
    placed: Option<(RECT, bool)>,
    /// A minimize's half copy, made on the capture worker.
    captured: Option<Px>,
    /// A minimize's full-resolution PNG, made on the capture worker after the half copy.
    packing: Option<Receiver<Option<Arc<[u8]>>>>,
    /// A restore's full-resolution copy, unpacked while it flies, for its last frame.
    unpacking: Option<Receiver<Option<Px>>>,
    /// A minimize's close copy, covering where the window was until the strips take off.
    cover: Option<Face>,
}

unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

fn intersect(a: RECT, b: RECT) -> RECT {
    RECT { left: a.left.max(b.left), top: a.top.max(b.top), right: a.right.min(b.right), bottom: a.bottom.min(b.bottom) }
}

/// The smallest rectangle holding both.
pub fn union(a: RECT, b: RECT) -> RECT {
    RECT { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) }
}

fn is_empty(r: RECT) -> bool {
    r.right <= r.left || r.bottom <= r.top
}

/// The part of `whole` (a window's rectangle, invisible resize borders included) that its DWM
/// thumbnail shows, `source` being its size. The thumbnail leaves the invisible borders out: drawn
/// over `whole` it came out up to 2 % larger and a border's width off. The borders are on the sides
/// and the bottom, of equal width; a maximized window can also have one at the top.
pub fn thumbnail_rect(whole: RECT, source: (i32, i32)) -> RECT {
    let (w, h) = (whole.right - whole.left, whole.bottom - whole.top);
    let (sw, sh) = source;
    if sw <= 0 || sh <= 0 || sw > w || sh > h {
        return whole;
    }
    let side = (w - sw) / 2;
    let top = (h - sh - side).max(0);
    RECT { left: whole.left + side, top: whole.top + top, right: whole.left + side + sw, bottom: whole.top + top + sh }
}

fn local(r: RECT, screen: RECT) -> Edges {
    Edges { left: (r.left - screen.left) as f32, top: (r.top - screen.top) as f32, right: (r.right - screen.left) as f32, bottom: (r.bottom - screen.top) as f32 }
}

/// A transparent, click-through window over `screen` for the length of a flight.
fn create_window(screen: RECT) -> Option<HWND> {
    static CLASS: OnceLock<bool> = OnceLock::new();
    let class = w!("PikoGenie");
    unsafe {
        let inst = GetModuleHandleW(None).ok()?;
        CLASS.get_or_init(|| RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(overlay_proc), hInstance: inst.into(), lpszClassName: class, ..Default::default() }) != 0);
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            w!(""),
            WS_POPUP,
            screen.left,
            screen.top,
            screen.right - screen.left,
            screen.bottom - screen.top,
            None,
            None,
            Some(inst.into()),
            None,
        )
        .ok()
    }
}

pub(crate) fn destroy(h: HWND) {
    unsafe {
        let _ = DestroyWindow(h);
    }
}

/// The window the strips are drawn on, with the root of its visual tree.
pub(crate) fn create_overlay(comp: &Compositor, screen: RECT) -> Option<(HWND, DesktopWindowTarget, ContainerVisual)> {
    let overlay = create_window(screen)?;
    let tree = || -> Result<(DesktopWindowTarget, ContainerVisual)> {
        let target = unsafe { comp.cast::<ICompositorDesktopInterop>()?.CreateDesktopWindowTarget(overlay, true)? };
        let root = comp.CreateContainerVisual()?;
        root.SetRelativeSizeAdjustment(Vector2 { X: 1.0, Y: 1.0 })?;
        target.SetRoot(&root)?;
        Ok((target, root))
    };
    match tree() {
        Ok((target, root)) => Some((overlay, target, root)),
        Err(_) => {
            destroy(overlay);
            None
        }
    }
}

/// A minimize's stand-in window and overlay, made ahead of time and hidden: made when the window
/// minimizes, they took 2–10 ms, each a frame of what is behind the window before the genie.
struct Spare {
    stand: HWND,
    overlay: HWND,
    comp: Compositor,
    target: DesktopWindowTarget,
    root: ContainerVisual,
}

thread_local! {
    static SPARE: RefCell<Option<Spare>> = const { RefCell::new(None) };
}

fn make_spare() -> Option<Spare> {
    let comp = crate::gfx::compositor().ok()?;
    let screen = RECT { left: 0, top: 0, right: 1, bottom: 1 }; // sized when taken
    let stand = create_window(screen)?;
    let Some((overlay, target, root)) = create_overlay(&comp, screen) else {
        destroy(stand);
        return None;
    };
    Some(Spare { stand, overlay, comp, target, root })
}

/// Makes the next minimize's windows now, while nothing waits on them.
pub fn prewarm() {
    if SPARE.with(|s| s.borrow().is_none()) {
        let spare = make_spare();
        SPARE.with(|s| *s.borrow_mut() = spare);
    }
}

/// The spare windows sized to `screen` (made on the spot if there are none).
fn take_spare(screen: RECT) -> Option<Spare> {
    let s = SPARE.with(|s| s.borrow_mut().take()).or_else(make_spare)?;
    for h in [s.stand, s.overlay] {
        unsafe {
            let _ = SetWindowPos(h, None, screen.left, screen.top, screen.right - screen.left, screen.bottom - screen.top, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
    Some(s)
}

fn drop_spare() {
    if let Some(s) = SPARE.try_with(|s| s.try_borrow_mut().ok().and_then(|mut s| s.take())).ok().flatten() {
        destroy(s.stand);
        destroy(s.overlay);
    }
}

/// Shows the overlay right under `behind` in one step: showing it at the top first could put a
/// full-window copy over the dock for a frame.
pub(super) fn show_overlay(overlay: HWND, behind: HWND) {
    unsafe {
        let _ = SetWindowPos(overlay, Some(behind), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}

struct Piece {
    visual: windows::UI::Composition::SpriteVisual,
    /// First source row and row count, in copy pixels.
    top: f32,
    rows: f32,
}

/// Cuts `image` into the strips of a window `window_height` screen pixels tall.
fn cut(comp: &Compositor, root: &ContainerVisual, image: &Px, window_height: u32) -> Result<Vec<Piece>> {
    let surface = crate::gfx::image_surface(image.w, image.h, &image.bgra)?;
    let count = (window_height / STRIP_ROWS).clamp(1, MAX_STRIPS);
    // A full-size copy is cut on whole rows, so the first frame matches the screen exactly; a
    // reduced one on fractions, so every strip is stretched by the same amount.
    let exact = image.h == window_height;
    let row = |i: u32| {
        let r = i as f32 * image.h as f32 / count as f32;
        if exact {
            r.floor()
        } else {
            r
        }
    };
    let kids = root.Children()?;
    (0..count)
        .map(|i| {
            let (top, rows) = (row(i), row(i + 1) - row(i));
            let brush = comp.CreateSurfaceBrushWithSurface(&surface)?;
            brush.SetStretch(CompositionStretch::None)?;
            brush.SetHorizontalAlignmentRatio(0.0)?;
            brush.SetVerticalAlignmentRatio(0.0)?;
            // This strip's first row at the top of the visual.
            brush.SetTransformMatrix(Matrix3x2::translation(0.0, -top))?;
            // The visual has the strip's natural size; its animated scale squeezes it into place.
            let visual = comp.CreateSpriteVisual()?;
            visual.SetSize(Vector2 { X: image.w as f32, Y: rows + OVERLAP_ROWS })?;
            visual.SetBrush(&brush)?;
            kids.InsertAtTop(&visual)?;
            Ok(Piece { visual, top, rows })
        })
        .collect()
}

/// Ties every strip to two shared values, `bend` and `shift`, set to the flight's first frame (the
/// window, or the slot when `reverse`). The expressions are `Genie::frame` for the compositor: a
/// strip's top is its resting row plus `shift`, its bottom stops at the slot, and its sides follow
/// the cosine funnel scaled by `bend`.
fn bind(comp: &Compositor, genie: &Genie, pieces: &[Piece], image: (f32, f32), reverse: bool) -> Result<CompositionPropertySet> {
    if genie.scale {
        return bind_scale(comp, genie, pieces, image, reverse);
    }
    let (window, slot) = (genie.window, genie.slot);
    let travel = (slot.bottom - window.top).max(0.0);
    let at = |p: f32| if reverse { 1.0 - p } else { p };
    let drive = comp.CreatePropertySet()?;
    drive.InsertScalar(h!("bend"), Genie::bend(at(0.0)))?;
    drive.InsertScalar(h!("shift"), Genie::slide(at(0.0)) * travel)?;
    // How far along the funnel the middle of the strip is, eased by a cosine.
    let curve = format!(
        "((1 - Cos(3.14159265 * Clamp(((y0 + Min(y1, {bottom:.3} - d.shift)) * 0.5 + d.shift - ({top:.3})) / {span:.3}, 0, 1))) * 0.5 * d.bend)",
        bottom = slot.bottom,
        top = window.top,
        span = (slot.top - window.top).max(1.0),
    );
    let offset = format!("Vector3(({left:.3}) + ({shrink:.3}) * {curve}, y0 + d.shift, 0)", left = window.left, shrink = slot.left - window.left);
    let scale = format!(
        "Vector3((({width:.3}) + ({narrow:.3}) * {curve}) / {source:.3}, Max(Min(y1, {bottom:.3} - d.shift) - y0, 0) / rows, 1)",
        width = window.right - window.left,
        narrow = (slot.right - slot.left) - (window.right - window.left),
        source = image.0,
        bottom = slot.bottom,
    );
    let offset = comp.CreateExpressionAnimationWithExpression(&HSTRING::from(offset))?;
    let scale = comp.CreateExpressionAnimationWithExpression(&HSTRING::from(scale))?;
    offset.SetReferenceParameter(h!("d"), &drive)?;
    scale.SetReferenceParameter(h!("d"), &drive)?;
    // Screen rows per source row.
    let stretch = (window.bottom - window.top) / image.1;
    for p in pieces {
        let y0 = window.top + p.top * stretch;
        let y1 = y0 + p.rows * stretch;
        // Each start takes a copy of the animation with these values.
        offset.SetScalarParameter(h!("y0"), y0)?;
        offset.SetScalarParameter(h!("y1"), y1)?;
        scale.SetScalarParameter(h!("y0"), y0)?;
        scale.SetScalarParameter(h!("y1"), y1)?;
        scale.SetScalarParameter(h!("rows"), p.rows)?;
        p.visual.StartAnimation(h!("Offset"), &offset)?;
        p.visual.StartAnimation(h!("Scale"), &scale)?;
    }
    Ok(drive)
}

/// The Scale effect: one piece whose rectangle runs straight from the window to the slot as
/// `p` goes from 0 to 1.
fn bind_scale(comp: &Compositor, genie: &Genie, pieces: &[Piece], image: (f32, f32), reverse: bool) -> Result<CompositionPropertySet> {
    let (w, s) = (genie.window, genie.slot);
    let drive = comp.CreatePropertySet()?;
    drive.InsertScalar(h!("p"), if reverse { 1.0 } else { 0.0 })?;
    let lerp = |a: f32, b: f32| format!("(({a:.3}) + ({d:.3}) * d.p)", d = b - a);
    let offset = format!("Vector3({}, {}, 0)", lerp(w.left, s.left), lerp(w.top, s.top));
    let scale = format!("Vector3({} / {:.3}, {} / rows, 1)", lerp(w.right - w.left, s.right - s.left), image.0, lerp(w.bottom - w.top, s.bottom - s.top));
    let offset = comp.CreateExpressionAnimationWithExpression(&HSTRING::from(offset))?;
    let scale = comp.CreateExpressionAnimationWithExpression(&HSTRING::from(scale))?;
    offset.SetReferenceParameter(h!("d"), &drive)?;
    scale.SetReferenceParameter(h!("d"), &drive)?;
    for p in pieces {
        scale.SetScalarParameter(h!("rows"), p.rows.max(1.0))?;
        p.visual.StartAnimation(h!("Offset"), &offset)?;
        p.visual.StartAnimation(h!("Scale"), &scale)?;
    }
    Ok(drive)
}

/// Starts the flight bound by `bind`: the compositor animates `bend` and `shift` (or the Scale
/// effect's `p`) for `seconds`.
fn launch(comp: &Compositor, genie: &Genie, drive: &CompositionPropertySet, reverse: bool, seconds: f32) -> Result<()> {
    let travel = (genie.slot.bottom - genie.window.top).max(0.0);
    let at = |p: f32| if reverse { 1.0 - p } else { p };
    let linear = comp.CreateLinearEasingFunction()?;
    let duration = TimeSpan { Duration: (seconds * 1e7) as i64 };
    let animate = |name: &HSTRING, curve: fn(f32) -> f32, amount: f32| -> Result<()> {
        let a = comp.CreateScalarKeyFrameAnimation()?;
        a.SetDuration(duration)?;
        for step in 0..=KEYFRAMES {
            let p = step as f32 / KEYFRAMES as f32;
            a.InsertKeyFrameWithEasingFunction(p, curve(at(p)) * amount, &linear)?;
        }
        drive.StartAnimation(name, &a)?;
        Ok(())
    };
    if genie.scale {
        return animate(h!("p"), smoothstep, 1.0);
    }
    animate(h!("bend"), Genie::bend, 1.0)?;
    animate(h!("shift"), Genie::slide, travel)
}

/// Nothing is drawn beyond the slot: strips vanish as they enter it.
fn clip_at_slot(comp: &Compositor, root: &ContainerVisual, genie: &Genie, turn: Turn) -> Result<()> {
    let below = turn.size().1 - genie.slot.bottom;
    root.SetClip(&comp.CreateInsetClipWithInsets(0.0, 0.0, 0.0, below.max(0.0))?)
}

fn foreground() -> HWND {
    unsafe { GetForegroundWindow() }
}

// ---------------- closing ----------------
//
// A calmed window has lost Windows' close animation, and once it is hidden there is nothing left
// of it to animate. So the window in front is copied now and then (when it comes to the front,
// on a mouse press — it may be on the close button —, after a move, and every few seconds if the
// user did something), each copy on an overlay of its own that sits, shown, right behind the
// window, where nobody sees it. When the window hides, its copy is already there: no frame shows
// the desktop (showing the copy only then flickered). It comes up above the other windows and
// shrinks a little as it fades, like Windows'. A move, a minimize or another desktop drops it.

/// Posted by the copying worker when a copy is ready.
pub const WM_DOCK_FACE: u32 = WM_APP + 94;
/// Copies at most this often…
const FACE_GAP: Duration = Duration::from_millis(350);
/// How far the copy shrinks as it fades (Windows 11's close).
const CLOSE_SCALE: f32 = 0.94;

/// The window in front, copied and ready to fade.
struct Face {
    hwnd: isize,
    /// Its rectangle when copied (a window moved since is not faded where it no longer is).
    window: RECT,
    /// The part of it copied: the overlay's rectangle.
    visible: RECT,
    overlay: HWND,
    comp: Compositor,
    _target: DesktopWindowTarget,
    visual: windows::UI::Composition::SpriteVisual,
}

impl Drop for Face {
    fn drop(&mut self) {
        destroy(self.overlay);
    }
}

/// A copy being made.
struct Shot {
    hwnd: isize,
    window: RECT,
    visible: RECT,
    round: f32,
    rx: Receiver<Option<Px>>,
}

thread_local! {
    static FACE: RefCell<Option<Face>> = const { RefCell::new(None) };
    static SHOT: RefCell<Option<Shot>> = const { RefCell::new(None) };
    /// The close copy of a window that has just started minimizing: it still shows the window
    /// where it was, until the genie's stand-in is up (see `face_minimizing`).
    static MINIMIZING: RefCell<Option<(Face, Instant)>> = const { RefCell::new(None) };
    /// The last copy started: which window, when, and the input tick then.
    static LAST_FACE: std::cell::Cell<Option<(isize, Instant, u32)>> = const { std::cell::Cell::new(None) };
    /// Until when a close fade plays: the screen then shows it, not the window behind.
    static FADING: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    /// The window in front is being moved or sized by the user (between `MOVESIZESTART` and
    /// `MOVESIZEEND`): no copy may be parked behind it, it would stay where the drag began.
    /// The window (0: none).
    static MOVING: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}

/// Drops the parked copy and any copy being made.
fn drop_face() {
    FACE.with(|f| f.borrow_mut().take());
    SHOT.with(|s| s.borrow_mut().take());
}

/// The user started (`true`) or ended a move or resize of the window in front. Its copy goes at
/// once, synchronously with the start of the drag; a new one is made where it ends.
pub fn face_moving(h: HWND, start: bool) {
    MOVING.set(if start { h.0 as isize } else { 0 });
    if start {
        drop_face();
        LAST_FACE.set(None);
    } else {
        face(h, true);
    }
}

/// A close fade is on screen (a copy taken now would keep a ghost of the closed window).
fn fading() -> bool {
    FADING.get().is_some_and(|t| Instant::now() < t)
}

fn last_input() -> u32 {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut li = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    if unsafe { GetLastInputInfo(&mut li) }.as_bool() { li.dwTime } else { 0 }
}

/// What is drawn of `h`, without its invisible resize borders.
pub(super) fn frame_bounds(h: HWND) -> Option<RECT> {
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
    let mut r = RECT::default();
    unsafe { DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut RECT as *mut _, std::mem::size_of::<RECT>() as u32) }.ok()?;
    (!is_empty(r)).then_some(r)
}

/// Copies window `h` for its close animation, if it is calmed and on screen. Skipped if copied
/// less than `FACE_GAP` ago, and unless `fresh`, if it is the same window and the user has done
/// nothing since (its copy is likely still right).
pub fn face(h: HWND, fresh: bool) {
    // A copy kept for a minimize the genie never took (it would stay where its window was).
    MINIMIZING.with(|m| m.borrow_mut().take_if(|(_, at)| at.elapsed() > Duration::from_secs(1)));
    unsafe {
        if !flies(h) || IsIconic(h).as_bool() || !IsWindowVisible(h).as_bool() {
            return;
        }
    }
    prewarm();
    let k = h.0 as isize;
    if MOVING.get() != 0 {
        return; // copied where the drag ends
    }
    // Its copy goes back right behind it (other windows may have come between), if it is still
    // exactly where the window is; a copy anywhere else is a ghost.
    let mut now = RECT::default();
    let _ = unsafe { GetWindowRect(h, &mut now) };
    FACE.with(|f| {
        let mut f = f.borrow_mut();
        match f.as_ref() {
            Some(face) if face.hwnd == k && face.window == now => place_under(face.overlay, h),
            Some(_) => drop(f.take()),
            None => {}
        }
    });
    if fading() {
        return; // copied once the fade is over (`Closing::step`)
    }
    let input = last_input();
    if let Some((was, at, tick)) = LAST_FACE.get() {
        if at.elapsed() < FACE_GAP || (!fresh && was == k && tick == input) {
            return;
        }
    }
    if SHOT.with(|s| s.borrow().is_some()) {
        return;
    }
    let mut window = RECT::default();
    if unsafe { GetWindowRect(h, &mut window) }.is_err() {
        return;
    }
    let Some(screen) = monitor_rect(unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) }) else { return };
    let visible = intersect(frame_bounds(h).unwrap_or(window), screen);
    if is_empty(visible) {
        return;
    }
    let Some(permit) = CapturePermit::acquire() else { return };
    let layered = unsafe { GetWindowLongW(h, GWL_EXSTYLE) } as u32 & WS_EX_LAYERED.0 != 0;
    // Windows 11 rounds a window's corners (8 px at 100 %) unless it fills the screen.
    let round = if unsafe { IsZoomed(h) }.as_bool() { 0.0 } else { 8.0 * unsafe { GetDpiForWindow(h) } as f32 / 96.0 };
    let (tx, rx) = channel();
    let worker = std::thread::Builder::new().name("piko-close-copy".into()).spawn(move || {
        let image = capture(visible, layered);
        drop(permit);
        let _ = tx.send(image);
        crate::sys::post_raw(WM_DOCK_FACE, 0, 0);
    });
    if worker.is_ok() {
        LAST_FACE.set(Some((k, Instant::now(), input)));
        SHOT.with(|s| *s.borrow_mut() = Some(Shot { hwnd: k, window, visible, round, rx }));
    }
}

/// A copy is ready: it goes on a hidden overlay of its own, replacing the last one.
pub fn face_ready() {
    let Some(shot) = SHOT.with(|s| s.borrow_mut().take()) else { return };
    let image = match shot.rx.try_recv() {
        Ok(Some(image)) => image,
        Err(TryRecvError::Empty) => {
            SHOT.with(|s| *s.borrow_mut() = Some(shot));
            return;
        }
        _ => return,
    };
    let h = HWND(shot.hwnd as *mut _);
    // Hidden or moved while it was copied: the copy may show what is behind it.
    let mut now = RECT::default();
    if unsafe { !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() || GetWindowRect(h, &mut now).is_err() } || now != shot.window || fading() || MOVING.get() != 0 {
        LAST_FACE.set(None); // copied again at the next chance
        return;
    }
    // The same window where it was: only the picture changes, on the overlay already parked
    // behind it (no new window, no change in the stacking order).
    let reused = FACE.with(|f| {
        let f = f.borrow();
        let Some(face) = f.as_ref().filter(|f| f.hwnd == shot.hwnd && f.window == shot.window && f.visible == shot.visible) else { return false };
        let swap = || -> Result<()> {
            let surface = crate::gfx::image_surface(image.w, image.h, &image.bgra)?;
            let brush = face.comp.CreateSurfaceBrushWithSurface(&surface)?;
            brush.SetStretch(CompositionStretch::Fill)?;
            face.visual.SetBrush(&brush)
        };
        swap().is_ok()
    });
    if reused {
        return;
    }
    let made = (|| -> Option<Face> {
        let comp = crate::gfx::compositor().ok()?;
        let (overlay, target, root) = create_overlay(&comp, shot.visible)?;
        activatable(overlay);
        let build = || -> Result<windows::UI::Composition::SpriteVisual> {
            let surface = crate::gfx::image_surface(image.w, image.h, &image.bgra)?;
            let brush = comp.CreateSurfaceBrushWithSurface(&surface)?;
            brush.SetStretch(CompositionStretch::Fill)?;
            let visual = comp.CreateSpriteVisual()?;
            let (w, h) = (image.w as f32, image.h as f32);
            visual.SetSize(Vector2 { X: w, Y: h })?;
            visual.SetCenterPoint(Vector3 { X: w / 2.0, Y: h / 2.0, Z: 0.0 })?;
            visual.SetBrush(&brush)?;
            if shot.round > 0.0 {
                let shape = comp.CreateRoundedRectangleGeometry()?;
                shape.SetSize(Vector2 { X: w, Y: h })?;
                shape.SetCornerRadius(Vector2 { X: shot.round, Y: shot.round })?;
                visual.SetClip(&comp.CreateGeometricClipWithGeometry(&shape)?)?;
            }
            root.Children()?.InsertAtTop(&visual)?;
            Ok(visual)
        };
        match build() {
            Ok(visual) => Some(Face { hwnd: shot.hwnd, window: shot.window, visible: shot.visible, overlay, comp, _target: target, visual }),
            Err(_) => {
                destroy(overlay);
                None
            }
        }
    })();
    if let Some(f) = made {
        place_under(f.overlay, h);
        // The old copy goes after the new one is up (both behind the window).
        FACE.with(|old| *old.borrow_mut() = Some(f));
    }
}

/// Lets Windows activate the copy waiting behind its window. When the window goes, Windows
/// activates the window next in line and brings it to the front, over the copy (the flash before
/// the fade), unless that is the copy itself: still where it was, it fades, and once it is gone
/// Windows activates the next window. Owned by a window of Piko's, it stays out of the taskbar
/// and Alt+Tab (as a tool window, Windows would pass it over). The owner is shown, though of no
/// size: Alt+Tab lists a window whose owner is hidden as an app of its own (the copy showed there
/// as a second of the app it copies).
fn activatable(overlay: HWND) {
    thread_local! {
        static OWNER: HWND = unsafe {
            // Disabled: when the copy goes while active, Windows hands activation to its owner,
            // which would then take the keyboard from the app that should come forward.
            let h = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w!("STATIC"), w!(""), WS_POPUP | WS_DISABLED, 0, 0, 0, 0, None, None, None, None).unwrap_or_default();
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            h
        };
    }
    unsafe {
        let owner = OWNER.with(|o| *o);
        // Owned windows stay above their owner: at the bottom, it leaves the copy free to go right
        // behind any window (activating the last copy brought it up).
        let _ = SetWindowPos(owner, Some(HWND_BOTTOM), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        let ex = GetWindowLongW(overlay, GWL_EXSTYLE) as u32 & !(WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0);
        SetWindowLongW(overlay, GWL_EXSTYLE, ex as i32);
        SetWindowLongPtrW(overlay, GWLP_HWNDPARENT, owner.0 as isize);
    }
}

/// Shows `overlay` right behind `h`, not on top of everything.
fn place_under(overlay: HWND, h: HWND) {
    unsafe {
        if GetWindow(h, GW_HWNDNEXT).ok() == Some(overlay) && IsWindowVisible(overlay).as_bool() {
            return; // already there: moving it would only risk a frame of it in front
        }
        // Out of the always-on-top layer first (a new overlay starts there), while still hidden.
        if GetWindowLongW(overlay, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0 {
            let _ = SetWindowPos(overlay, Some(HWND_NOTOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        let _ = SetWindowPos(overlay, Some(h), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}

/// Window `h` has started minimizing (it is already off the screen). Its close copy, parked right
/// behind it, still shows it where it was: it stays up until the genie's stand-in covers it, since
/// dropping it now shows what is behind for a frame or two (the flash before the genie).
pub fn face_minimizing(h: HWND) {
    let k = h.0 as isize;
    if let Some(face) = FACE.with(|f| f.borrow_mut().take_if(|f| f.hwnd == k)) {
        retire(face);
    }
}

/// The minimize was handled: a copy the genie didn't take would stay where the window was.
pub fn minimizing_done() {
    MINIMIZING.with(|m| m.borrow_mut().take());
}

/// A close copy that has to go. Its window minimizing (Windows activates the next window, and
/// that news comes before the minimize's), it is kept until the genie takes over instead.
fn retire(face: Face) {
    let h = HWND(face.hwnd as *mut _);
    if unsafe { IsIconic(h) }.as_bool() && flies(h) {
        MINIMIZING.with(|m| *m.borrow_mut() = Some((face, Instant::now())));
    }
}

/// Window `h` moved, resized, (un)maximized or is minimizing: its copy would show around it, so
/// it goes (a new one is made when the move ends).
pub fn face_moved(h: HWND) {
    let k = h.0 as isize;
    FACE.with(|f| {
        let mut f = f.borrow_mut();
        let Some(face) = f.as_ref().filter(|f| f.hwnd == k) else { return };
        let mut now = RECT::default();
        let same = unsafe { GetWindowRect(h, &mut now).is_ok() && !IsIconic(h).as_bool() } && now == face.window;
        if !same {
            if let Some(face) = f.take() {
                retire(face);
            }
        }
    });
}

/// `fg` came to the front. A copy lives only behind the window in front: the hooks that see its
/// window move, size and hide follow the front app's process, so a copy left behind another
/// window would stay where that window was (a ghost, even after it closed). Piko's own windows
/// in front (a dock menu) keep it: they are passing, and the window can't move meanwhile. A copy's
/// window gone from view without being hidden (another virtual desktop) drops it too.
pub fn face_check(fg: HWND) {
    let k = fg.0 as isize;
    // A drag whose end went unseen (its app lost the front meanwhile) must not stop every copy.
    if MOVING.get() != 0 && MOVING.get() != k {
        MOVING.set(0);
    }
    let ours = {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(fg, Some(&mut pid)) };
        pid == unsafe { windows::Win32::System::Threading::GetCurrentProcessId() }
    };
    FACE.with(|f| {
        let mut f = f.borrow_mut();
        let Some(face) = f.as_ref() else { return };
        let h = HWND(face.hwnd as *mut _);
        if (face.hwnd != k && !ours) || cloaked(h) || !unsafe { IsWindowVisible(h) }.as_bool() || !flies(h) {
            if let Some(face) = f.take() {
                retire(face);
            }
        }
    });
    if !ours {
        SHOT.with(|s| {
            s.borrow_mut().take_if(|s| s.hwnd != k);
        });
    }
}

/// DWM hides `h` (another virtual desktop, a suspended Store app).
fn cloaked(h: HWND) -> bool {
    let mut c = 0u32;
    unsafe {
        let _ = windows::Win32::Graphics::Dwm::DwmGetWindowAttribute(h, windows::Win32::Graphics::Dwm::DWMWA_CLOAKED, &mut c as *mut u32 as *mut _, 4);
    }
    c != 0
}

/// A close animation playing; its overlay goes when it is dropped.
pub struct Closing {
    face: Face,
    until: Instant,
}

impl Closing {
    /// Still playing. A window that came over the copy anyway (Windows can refuse Piko the
    /// front once another app is in the foreground) has the copy moved up among the
    /// always-on-top windows, under the docks: a frame off screen, rather than the whole fade.
    pub fn step(&self, now: Instant) -> bool {
        let overlay = self.face.overlay;
        if unsafe { GetWindowLongW(overlay, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST.0 == 0 && covered(overlay) {
            unsafe {
                let mut after = HWND_TOPMOST;
                let mut dock = None;
                while let Ok(d) = FindWindowExW(None, dock, w!("PikoDock"), None) {
                    (after, dock) = (d, Some(d)); // in z-order: the last is the lowest
                }
                let _ = SetWindowPos(overlay, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
        if now >= self.until && !fading() {
            face(foreground(), true); // the window now in front, without the fade over it
        }
        now < self.until
    }
}

/// A visible app window is in front of `overlay`, over some of it.
fn covered(overlay: HWND) -> bool {
    let mut r = RECT::default();
    if unsafe { GetWindowRect(overlay, &mut r) }.is_err() {
        return false;
    }
    let mut w = overlay;
    while let Ok(above) = unsafe { GetWindow(w, GW_HWNDPREV) } {
        w = above;
        if unsafe { GetWindowLongW(w, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST.0 != 0 {
            return false; // always-on-top windows from here up, over every app
        }
        let mut a = RECT::default();
        if unsafe { IsWindowVisible(w).as_bool() && GetWindowRect(w, &mut a).is_ok() } && !is_empty(intersect(a, r)) && !cloaked(w) {
            return true;
        }
    }
    false
}

/// Window `h` was hidden (closed, or put away to the tray). It gets its transitions back, so when
/// it is shown again Windows opens it with its own animation; and if it is the window last copied,
/// that copy shrinks a little and fades where it was, over the apps and under the dock.
pub fn closed(h: HWND, seconds: f32) -> Option<Closing> {
    let k = h.0 as isize;
    let was_calm = flies(h);
    SEEN.with(|s| s.borrow_mut().remove(&k));
    // Taken before `uncalm`, which drops a copy behind a window that animates itself.
    let face = FACE.with(|f| f.borrow_mut().take_if(|f| f.hwnd == k));
    if was_calm {
        uncalm(h);
    }
    if SHOT.with(|s| s.borrow().as_ref().is_some_and(|s| s.hwnd == k)) {
        SHOT.with(|s| s.borrow_mut().take()); // what it copies now is what is behind it
    }
    let face = face?;
    // Minimized first (to the tray): the genie took it. Moved since its copy: not where it was
    // (`face_moved` normally drops it before).
    let mut now = RECT::default();
    let moved = unsafe { GetWindowRect(h, &mut now) }.is_ok() && now != face.window;
    if !was_calm || moved || unsafe { IsIconic(h) }.as_bool() {
        return None;
    }
    let play = || -> Result<()> {
        let c = &face.comp;
        let ease = c.CreateCubicBezierEasingFunction(Vector2 { X: 0.4, Y: 0.0 }, Vector2 { X: 1.0, Y: 1.0 })?;
        let duration = TimeSpan { Duration: (seconds * 1e7) as i64 };
        let fade = c.CreateScalarKeyFrameAnimation()?;
        fade.InsertKeyFrame(0.0, 1.0)?;
        fade.InsertKeyFrameWithEasingFunction(1.0, 0.0, &ease)?;
        fade.SetDuration(duration)?;
        let shrink = c.CreateVector3KeyFrameAnimation()?;
        shrink.InsertKeyFrame(0.0, Vector3 { X: 1.0, Y: 1.0, Z: 1.0 })?;
        shrink.InsertKeyFrameWithEasingFunction(1.0, Vector3 { X: CLOSE_SCALE, Y: CLOSE_SCALE, Z: 1.0 }, &ease)?;
        shrink.SetDuration(duration)?;
        face.visual.StartAnimation(h!("Opacity"), &fade)?;
        face.visual.StartAnimation(h!("Scale"), &shrink)
    };
    play().ok()?;
    let until = Instant::now() + Duration::from_secs_f32(seconds) + Duration::from_millis(50);
    FADING.set(Some(FADING.get().map_or(until, |t| t.max(until))));
    // Windows has just activated another window and raised it over the copy: back in front, in
    // its own layer (moved among the always-on-top windows, it would be off screen for a frame).
    unsafe {
        let _ = SetWindowPos(face.overlay, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
    Some(Closing { face, until })
}

impl Flight {
    /// A window has started minimizing (it is already off the screen): put its stand-in up where
    /// it was and fly it into `slot` (screen pixels) once the screen copy arrives.
    /// `from` is the whole window, invisible borders included; `frame` bounds what is copied (the
    /// work area for a maximized window).
    pub fn minimize(hwnd: HWND, from: RECT, frame: RECT, slot: RECT, place: Place, seconds: f32) -> Option<Self> {
        let Place { screen, edge, behind, scale } = place;
        let turn = Turn::new(edge, screen);
        let visible = intersect(frame, screen);
        if is_empty(visible) || is_empty(slot) {
            return None;
        }
        let permit = CapturePermit::acquire()?;
        // The stand-in has a window of its own under the strips: DWM draws a thumbnail over
        // everything else in its window, and there it would hide the flight's first frames.
        let Spare { stand, overlay, comp, target, root } = take_spare(screen)?;
        let fail = || {
            destroy(stand);
            destroy(overlay);
        };
        let Ok(thumb) = (unsafe { DwmRegisterThumbnail(stand, hwnd) }) else {
            fail();
            return None;
        };
        let shown = unsafe { DwmQueryThumbnailSourceSize(thumb) }.map_or(from, |s| thumbnail_rect(from, (s.cx, s.cy)));
        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
            rcDestination: RECT { left: shown.left - screen.left, top: shown.top - screen.top, right: shown.right - screen.left, bottom: shown.bottom - screen.top },
            opacity: 255,
            fVisible: true.into(),
            fSourceClientAreaOnly: false.into(),
            ..Default::default()
        };
        unsafe {
            let _ = DwmUpdateThumbnailProperties(thumb, &props);
            // The stand-in first, every millisecond counts; the overlay (empty until take-off)
            // then goes between it and the dock.
            let _ = SetWindowPos(stand, Some(behind), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        show_overlay(overlay, behind);
        // The genie copies the window, not the desktop around its borders.
        let visible = intersect(visible, shown);
        let setup = || -> Result<Genie> {
            turn.apply(&root)?;
            let genie = Genie { window: turn.edges(local(visible, screen)), slot: turn.edges(local(slot, screen)), scale };
            clip_at_slot(&comp, &root, &genie, turn)?;
            Ok(genie)
        };
        let unregister = || unsafe {
            let _ = DwmUnregisterThumbnail(thumb);
        };
        let Ok(genie) = setup() else {
            unregister();
            fail();
            return None;
        };
        // Copying takes 30–80 ms however small the rectangle, so it runs on a worker from the
        // first moment; GDI reads what DWM composes next, and that includes the stand-in.
        let (tx, shot) = channel();
        let (packed, packing) = channel();
        let worker = std::thread::Builder::new().name("piko-genie-capture".into()).spawn(move || {
            let image = capture(visible, true).map(|i| turn.image(i));
            drop(permit);
            let _ = tx.send(image.as_ref().map(|i| Captured { restore: halved(i), image: i.clone() }));
            // After the flight has its copy, so it never waits for this.
            crate::sys::com_mta();
            let _ = packed.send(image.as_ref().and_then(pack));
        });
        if worker.is_err() {
            unregister();
            fail();
            return None;
        }
        Some(Self {
            hwnd,
            created: Instant::now(),
            seconds,
            foreground: foreground(),
            overlay,
            stand: Some(stand),
            comp,
            _target: target,
            root,
            turn,
            source: visible,
            genie,
            phase: Phase::Standing { thumb, shot },
            restoring: false,
            restore_pending: false,
            placed: placement(hwnd),
            captured: None,
            packing: Some(packing),
            unpacking: None,
            cover: MINIMIZING.with(|m| m.borrow_mut().take_if(|(f, _)| f.hwnd == hwnd.0 as isize)).map(|(f, _)| f),
        })
    }

    /// Flies a minimized window out of its dock `slot` (screen pixels) back to where `snap` was
    /// taken. The caller restores the real window when `take_restore` says so.
    pub fn restore(hwnd: HWND, snap: Snapshot, slot: RECT, place: Place, seconds: f32) -> Option<Self> {
        let Place { screen, edge, behind, scale } = place;
        // A copy turned for another edge (the dock moved meanwhile) would fly sideways.
        let source = intersect(snap.window, screen);
        if is_empty(source) || is_empty(slot) || snap.edge != edge || source != snap.window {
            return None;
        }
        let comp = crate::gfx::compositor().ok()?;
        let turn = Turn::new(edge, screen);
        let (overlay, target, root) = create_overlay(&comp, screen)?;
        let genie = Genie { window: turn.edges(local(source, screen)), slot: turn.edges(local(slot, screen)), scale };
        let height = (genie.window.bottom - genie.window.top) as u32;
        let image = &snap.image;
        let drive = turn
            .apply(&root)
            .and_then(|()| clip_at_slot(&comp, &root, &genie, turn))
            .and_then(|()| cut(&comp, &root, image, if genie.scale { 1 } else { height }))
            .and_then(|pieces| bind(&comp, &genie, &pieces, (image.w as f32, image.h as f32), true))
            .and_then(|drive| launch(&comp, &genie, &drive, true, seconds).map(|()| drive));
        let Ok(drive) = drive else {
            destroy(overlay);
            return None;
        };
        show_overlay(overlay, behind);
        Some(Self {
            hwnd,
            created: Instant::now(),
            seconds,
            foreground: foreground(),
            overlay,
            stand: None,
            comp,
            _target: target,
            root,
            turn,
            source,
            genie,
            phase: Phase::Flying { start: Instant::now(), _drive: drive, stand_in: None },
            restoring: true,
            restore_pending: true,
            placed: None,
            captured: None,
            packing: None,
            unpacking: snap.sharp.and_then(unpack_later),
            cover: None,
        })
    }

    /// Advances the flight; `false` once it has finished (or cannot go on).
    pub fn step(&mut self, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.created);
        if elapsed >= FLIGHT_TIMEOUT || (matches!(self.phase, Phase::Standing { .. }) && elapsed >= CAPTURE_TIMEOUT) {
            // Stale: never restore a window long after the click.
            self.restore_pending = false;
            return false;
        }
        match &mut self.phase {
            Phase::Standing { thumb, shot } => {
                let captured = match shot.try_recv() {
                    Ok(Some(c)) => c,
                    Err(TryRecvError::Empty) => return true,
                    Ok(None) | Err(TryRecvError::Disconnected) => return false,
                };
                let thumb = *thumb;
                let Ok(drive) = self.take_off(captured) else { return false };
                // The strips are where the window was: its close copy would show as they leave.
                self.cover = None;
                // The clock starts now, so copying the screen does not eat into the flight.
                self.phase = Phase::Flying { start: Instant::now(), _drive: drive, stand_in: Some((thumb, 0)) };
                true
            }
            // The compositor flies the strips; only the end is ours.
            Phase::Flying { start, stand_in, .. } => {
                if let Some((thumb, frames)) = stand_in {
                    *frames += 1;
                    if *frames > HANDOVER_FRAMES {
                        // The strips are certainly on screen: the stand-in can go.
                        unsafe {
                            let _ = DwmUnregisterThumbnail(*thumb);
                        }
                        *stand_in = None;
                    }
                }
                if now.saturating_duration_since(*start).as_secs_f32() < self.seconds {
                    return true;
                }
                if !self.restoring {
                    return false;
                }
                self.phase = Phase::Settling { until: now + SETTLE };
                self.show_sharp();
                true
            }
            Phase::Settling { until } => {
                let settling = now < *until;
                // A copy still being unpacked replaces the reduced one late.
                self.show_sharp();
                settling
            }
        }
    }

    /// `true`, once, when the real window has to be restored: the restore has reached full size,
    /// or ended early.
    pub fn take_restore(&mut self, finished: bool) -> bool {
        let due = finished || matches!(self.phase, Phase::Settling { .. });
        due && std::mem::take(&mut self.restore_pending)
    }

    /// Keeps the copy of a window that has just been minimized, to restore it with the genie.
    pub fn keep_snapshot(&mut self) {
        let Some(image) = self.captured.take() else { return };
        let sharp = self.packing.take().and_then(|p| p.try_recv().ok().flatten());
        keep(self.hwnd, Snapshot { image, window: self.source, edge: self.turn.edge, placed: self.placed, sharp });
    }

    /// A restore belongs to the click that started it: once another app wins the foreground it is
    /// stale. (A minimize normally hands the focus on, so it always stays current.)
    pub fn is_current(&self, fg: HWND) -> bool {
        current(self.restoring, self.foreground, self.hwnd, fg)
    }

    /// Puts the full-resolution copy over the strips at the window's full size once it is
    /// unpacked: the restore's last frame stays up while the real window repaints and must not
    /// look blurry.
    fn show_sharp(&mut self) {
        let Some(rx) = &self.unpacking else { return };
        let image = match rx.try_recv() {
            Ok(Some(i)) => i,
            Err(TryRecvError::Empty) => return,
            Ok(None) | Err(TryRecvError::Disconnected) => {
                self.unpacking = None;
                return;
            }
        };
        self.unpacking = None;
        let win = self.genie.window;
        // Without it the reduced copy stays up, as before.
        let _ = (|| -> Result<()> {
            let surface = crate::gfx::image_surface(image.w, image.h, &image.bgra)?;
            let brush = self.comp.CreateSurfaceBrushWithSurface(&surface)?;
            brush.SetStretch(CompositionStretch::Fill)?;
            let v = self.comp.CreateSpriteVisual()?;
            v.SetOffset(Vector3 { X: win.left, Y: win.top, Z: 0.0 })?;
            v.SetSize(Vector2 { X: win.right - win.left, Y: win.bottom - win.top })?;
            v.SetBrush(&brush)?;
            self.root.Children()?.InsertAtTop(&v)
        })();
    }

    /// Cuts the copy into strips, ties them to the genie and starts it.
    fn take_off(&mut self, c: Captured) -> Result<CompositionPropertySet> {
        let pieces = cut(&self.comp, &self.root, &c.image, if self.genie.scale { 1 } else { c.image.h })?;
        let drive = bind(&self.comp, &self.genie, &pieces, (c.image.w as f32, c.image.h as f32), false)?;
        launch(&self.comp, &self.genie, &drive, false, self.seconds)?;
        self.captured = Some(c.restore);
        Ok(drive)
    }
}

fn current(restoring: bool, from: HWND, target: HWND, fg: HWND) -> bool {
    !restoring || fg.is_invalid() || fg == from || fg == target
}

impl Drop for Flight {
    fn drop(&mut self) {
        if let Phase::Standing { thumb, .. } | Phase::Flying { stand_in: Some((thumb, _)), .. } = &self.phase {
            unsafe {
                let _ = DwmUnregisterThumbnail(*thumb);
            }
        }
        if let Some(s) = self.stand {
            destroy(s);
        }
        destroy(self.overlay);
    }
}

/// How long a flight lasts: the genie speed (0 Normal, 1 Fast, 2 Faster) re-timed by the dock's
/// motion profile and speed, like every other dock animation.
pub fn seconds(speed: u8, profile: u8, motion_speed: f32) -> f32 {
    let base = [0.5, 0.35, 0.25][speed.min(2) as usize];
    super::motion_timing(profile, motion_speed, base, 0.0).0
}

/// `r` (screen pixels: x, y, w, h) shrunk to the window's proportions, centred: where a minimized
/// window lives in its icon.
pub fn fit(r: [f32; 4], aspect: f32) -> RECT {
    let (w, h) = if aspect >= 1.0 { (r[2], r[2] / aspect) } else { (r[3] * aspect, r[3]) };
    let (l, t) = (r[0] + (r[2] - w) / 2.0, r[1] + (r[3] - h) / 2.0);
    RECT { left: l as i32, top: t as i32, right: (l + w) as i32, bottom: (t + h) as i32 }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GENIE: Genie = Genie {
        window: Edges { left: 200.0, top: 100.0, right: 1000.0, bottom: 600.0 },
        slot: Edges { left: 1200.0, top: 1000.0, right: 1260.0, bottom: 1060.0 },
        scale: false,
    };

    fn targets(t: f32) -> Vec<Edges> {
        let mut strips = vec![Strip { source_top: 0.0, source_bottom: 0.0, target: None }; 50];
        GENIE.frame(t, &mut strips);
        strips.iter().filter_map(|s| s.target).collect()
    }

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
    }

    #[test]
    fn the_genie_starts_as_the_window_and_ends_inside_the_slot() {
        let all = targets(0.0);
        assert!(all.iter().all(|e| e.left == 200.0 && e.right == 1000.0));
        assert!(all[0].top == 100.0 && all[49].bottom == 600.0);
        assert!(targets(1.0).is_empty());
    }

    #[test]
    fn strips_stay_joined_and_narrow_like_a_funnel() {
        for t in [0.2, 0.5, 0.8] {
            let all = targets(t);
            assert!(all.windows(2).all(|p| (p[0].bottom - p[1].top).abs() < 1e-3), "a gap at t={t}");
        }
        let widths: Vec<f32> = targets(0.6).iter().map(|e| e.right - e.left).collect();
        assert!(widths.windows(2).all(|p| p[1] <= p[0] + 1e-3));
    }

    #[test]
    fn nothing_shows_past_the_slot_or_narrower_than_it() {
        for i in 0..=20 {
            for e in targets(i as f32 / 20.0) {
                assert!(e.bottom <= 1060.0 + 1e-3);
                assert!(e.right - e.left >= 60.0 - 1e-3);
            }
        }
    }

    #[test]
    fn the_top_edge_waits_for_the_slide() {
        assert_eq!(targets(SLIDE_START)[0].top, 100.0);
    }

    #[test]
    fn the_stand_in_covers_exactly_what_showed_of_the_window() {
        // Measured at 125 %: the thumbnail leaves the invisible borders out.
        let cases = [
            (rect(200, 150, 1118, 757), (902, 599), rect(208, 150, 1110, 749)),
            (rect(-9, 26, 1929, 1089), (1920, 1045), rect(0, 35, 1920, 1080)),
            (rect(-9, 26, 1929, 1089), (1920, 1054), rect(0, 26, 1920, 1080)),
            (rect(0, 0, 100, 100), (120, 90), rect(0, 0, 100, 100)),
        ];
        for (whole, source, shown) in cases {
            assert_eq!(thumbnail_rect(whole, source), shown);
        }
    }

    #[test]
    fn a_turned_frame_maps_back_to_the_screen_and_flows_toward_the_dock() {
        let screen = rect(0, 0, 1920, 1080);
        let window = Edges { left: 600.0, top: 200.0, right: 1400.0, bottom: 800.0 };
        for (edge, slot) in [(1u8, Edges { left: 20.0, top: 500.0, right: 70.0, bottom: 550.0 }), (2, Edges { left: 1850.0, top: 500.0, right: 1900.0, bottom: 550.0 })] {
            let turn = Turn::new(edge, screen);
            let m = turn.matrix().unwrap_or_default();
            let show = |x: f32, y: f32| (x * m.M11 + y * m.M21 + m.M41, x * m.M12 + y * m.M22 + m.M42);
            let frame = turn.edges(window);
            for (x, y) in [show(frame.left, frame.top), show(frame.right, frame.bottom)] {
                assert!(x == window.left || x == window.right, "{edge} {x}");
                assert!(y == window.top || y == window.bottom, "{edge} {y}");
            }
            let slot = turn.edges(slot);
            assert!(slot.top > frame.bottom, "{edge}: the slot is beyond the window");
            let (w, h) = turn.size();
            assert!(frame.right <= w && slot.bottom <= h);
        }
    }

    #[test]
    fn a_turned_copy_keeps_every_pixel_once() {
        let image = Px { w: 3, h: 2, bgra: (0..6u8).flat_map(|i| [i, 0, 0, 255]).collect() };
        let screen = rect(0, 0, 1920, 1080);
        for edge in [1u8, 2] {
            let turned = Turn::new(edge, screen).image(image.clone());
            assert_eq!((turned.w, turned.h), (2, 3));
            let mut seen: Vec<u8> = turned.bgra.chunks(4).map(|p| p[0]).collect();
            seen.sort_unstable();
            assert_eq!(seen, vec![0, 1, 2, 3, 4, 5]);
        }
        assert_eq!(Turn::new(0, screen).image(image.clone()), image);
    }

    #[test]
    fn a_restore_cannot_take_the_focus_back_after_a_switch() {
        let h = |n: isize| HWND(n as *mut _);
        assert!(current(false, h(10), h(10), h(20)), "a minimize keeps its copy when the focus moves on");
        assert!(!current(true, h(10), h(30), h(20)));
        assert!(current(true, h(10), h(30), h(10)));
        assert!(current(true, h(10), h(30), h(30)));
        assert!(current(true, h(10), h(30), h(0)));
    }

    #[test]
    fn half_copies_average_each_block() {
        let image = Px { w: 2, h: 2, bgra: vec![0, 10, 20, 255, 20, 30, 40, 255, 40, 50, 60, 255, 60, 70, 80, 255] };
        assert_eq!(halved(&image), Px { w: 1, h: 1, bgra: vec![30, 40, 50, 255] });
        let one = Px { w: 1, h: 1, bgra: vec![1, 2, 3, 255] };
        assert_eq!(halved(&one), one);
    }

    #[test]
    fn one_screen_copy_at_a_time() {
        let first = CapturePermit::acquire();
        assert!(first.is_some());
        assert!(CapturePermit::acquire().is_none());
        drop(first);
        assert!(CapturePermit::acquire().is_some());
    }

    #[test]
    fn kept_copies_stay_under_their_count_and_memory() {
        let snap = |bytes: usize| Snapshot { image: Px { w: 1, h: 1, bgra: vec![0; bytes] }, window: rect(0, 0, 10, 10), edge: 0, placed: None, sharp: None };
        for i in 1..=10 {
            keep(HWND(i as *mut _), snap(4));
        }
        assert_eq!(SNAPS.with(|s| s.borrow().len()), MAX_SNAPS);
        assert!(has_snapshot(HWND(10 as *mut _)) && !has_snapshot(HWND(std::ptr::dangling_mut())), "the oldest go first");
        keep(HWND(11 as *mut _), snap(SNAP_BUDGET));
        assert_eq!(SNAPS.with(|s| s.borrow().len()), 1, "one huge copy pushes the others out");
        forget(HWND(11 as *mut _));
        assert!(!has_snapshot(HWND(11 as *mut _)));
    }

    #[test]
    fn a_minimized_window_lives_in_its_icon_at_its_own_proportions() {
        assert_eq!(fit([100.0, 200.0, 60.0, 60.0], 2.0), rect(100, 215, 160, 245));
        assert_eq!(fit([100.0, 200.0, 60.0, 60.0], 0.5), rect(115, 200, 145, 260));
    }

    #[test]
    fn a_packed_copy_comes_back_pixel_for_pixel() {
        crate::sys::com_mta();
        let image = Px { w: 37, h: 5, bgra: (0..37 * 5).flat_map(|i| [(i * 7 % 256) as u8, (i * 3 % 256) as u8, (i % 256) as u8, 255]).collect() };
        let packed = pack(&image).expect("packed");
        assert!(packed.len() < image.bgra.len() * 2);
        let back = unpack_later(packed).expect("worker").recv().expect("sent").expect("unpacked");
        assert_eq!(back, image);
    }

    /// When its window hides, the copy waiting behind it must already be on screen: sampled
    /// every few ms, the spot never shows what is behind both (the flash before the fade).
    #[test]
    #[ignore = "shows a window on screen and reads screen pixels"]
    fn native_the_copy_is_on_screen_the_moment_its_window_hides() {
        use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
        unsafe {
            // An ordinary window, as apps are (not always on top), brought to the front.
            let win = CreateWindowExW(WS_EX_TOOLWINDOW, w!("STATIC"), w!("Piko flash test"), WS_POPUP | WS_BORDER, 300, 300, 400, 300, None, None, None, None).expect("window");
            let _ = ShowWindow(win, SW_SHOW);
            let _ = SetWindowPos(win, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
            let pump = || {
                let mut m = MSG::default();
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
            };
            for _ in 0..20 {
                pump();
                std::thread::sleep(Duration::from_millis(10));
            }
            calm(&[win]);
            std::thread::sleep(OPENING);
            calm(&[win]);
            LAST_FACE.set(None);
            face(win, true);
            let t = Instant::now();
            while FACE.with(|f| f.borrow().is_none()) {
                assert!(t.elapsed() < Duration::from_secs(3));
                pump();
                face_ready();
            }
            for _ in 0..10 {
                pump();
                std::thread::sleep(Duration::from_millis(16));
            }
            // A copy of the composed screen (CAPTUREBLT: layered windows, like the overlay, too).
            use windows::Win32::Graphics::Gdi::{BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, SelectObject, CAPTUREBLT, SRCCOPY};
            let dc = GetDC(None);
            let mem = CreateCompatibleDC(Some(dc));
            let bmp = CreateCompatibleBitmap(dc, 4, 4);
            SelectObject(mem, bmp.into());
            let px = || {
                let _ = BitBlt(mem, 0, 0, 4, 4, Some(dc), 498, 448, SRCCOPY | CAPTUREBLT);
                GetPixel(mem, 2, 2).0
            };
            let light = |p: u32| (0..3).map(|i| ((p >> (i * 8)) & 255) as i32).sum::<i32>() / 3;
            assert!(light(px()) > 230, "the window is on screen");
            // A dark window that comes to the front a moment later, as the window Windows activates
            // when an app's window is gone (often only once its process ends, after it hid).
            unsafe extern "system" fn dark_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
                unsafe { DefWindowProcW(h, m, w, l) }
            }
            let class = w!("PikoFlashTestDark");
            let _ = RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(dark_proc),
                hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(windows::Win32::Graphics::Gdi::GetStockObject(windows::Win32::Graphics::Gdi::BLACK_BRUSH).0),
                lpszClassName: class,
                ..Default::default()
            });
            let dark = CreateWindowExW(WS_EX_TOOLWINDOW, class, w!(""), WS_POPUP, 250, 250, 500, 400, None, None, None, None).expect("dark");
            let _ = SetWindowPos(dark, Some(HWND_BOTTOM), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            for _ in 0..5 {
                pump();
                std::thread::sleep(Duration::from_millis(16));
            }
            let _ = ShowWindow(win, SW_HIDE);
            let closing = closed(win, 0.5);
            assert!(closing.is_some());
            let t = Instant::now();
            let mut seen = Vec::new();
            let mut raised = false;
            while t.elapsed() < Duration::from_millis(160) {
                seen.push((t.elapsed().as_millis(), light(px())));
                if !raised && t.elapsed() > Duration::from_millis(50) {
                    let _ = SetWindowPos(dark, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                    raised = true;
                }
                closing.as_ref().unwrap().step(Instant::now()); // as the dock does every frame
                pump();
            }
            let _ = DestroyWindow(dark);
            let _ = ReleaseDC(None, dc);
            FACE.with(|f| f.borrow_mut().take());
            uncalm(win);
            let _ = DestroyWindow(win);
            println!("{seen:?}");
            // On screen by the next frame (the window went before Piko could know), then fading
            // from white, it only ever darkens: never gone, then back.
            let first = seen.iter().position(|s| s.1 > 200).expect("the copy shows");
            assert!(seen[first].0 <= 17, "the copy is there by the next frame: {seen:?}");
            let fading = &seen[first..];
            assert!(fading.iter().all(|s| s.1 > 60), "the copy never leaves the screen: {seen:?}");
            assert!(fading.windows(2).all(|w| w[1].1 <= w[0].1 + 12), "the copy never leaves the screen: {seen:?}");
        }
    }

    /// The close animation with a window this test owns: once calmed it is copied onto an
    /// overlay behind it; hidden, it gets its transitions back (Windows opens it again with its
    /// own animation) and the copy fades on screen, then everything is gone.
    #[test]
    #[ignore = "needs an interactive desktop and DWM; shows a small window fading out"]
    fn native_a_hidden_window_fades_out_and_gets_its_transitions_back() {
        unsafe {
            let win = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w!("STATIC"), w!("Piko close test"), WS_OVERLAPPEDWINDOW, 140, 140, 320, 200, None, None, None, None).expect("window");
            let _ = ShowWindow(win, SW_SHOWNOACTIVATE);
            let pump = || {
                let mut m = MSG::default();
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
                std::thread::sleep(Duration::from_millis(10));
            };
            pump();
            face(win, true);
            assert!(SHOT.with(|s| s.borrow().is_none()), "not copied while it has its own close animation");
            calm(&[win]);
            std::thread::sleep(OPENING);
            calm(&[win]);
            assert!(flies(win));
            face(win, true);
            let t = Instant::now();
            while FACE.with(|f| f.borrow().as_ref().is_none_or(|f| f.hwnd != win.0 as isize)) {
                assert!(t.elapsed() < Duration::from_secs(3), "the copy arrives");
                pump();
                face_ready(); // the worker's message goes to Piko's main window, absent here
            }
            let overlay = FACE.with(|f| f.borrow().as_ref().map(|f| f.overlay)).unwrap();
            assert!(IsWindowVisible(overlay).as_bool(), "ready, behind the window");
            assert_eq!(GetWindow(win, GW_HWNDNEXT).ok(), Some(overlay), "right behind it");
            let _ = SetWindowPos(win, None, 150, 140, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER);
            face_moved(win);
            assert!(!IsWindow(Some(overlay)).as_bool(), "a move drops it");
            LAST_FACE.set(None);
            face(win, true);
            let t = Instant::now();
            while FACE.with(|f| f.borrow().is_none()) {
                assert!(t.elapsed() < Duration::from_secs(3), "copied again where it is now");
                pump();
                face_ready();
            }
            let overlay = FACE.with(|f| f.borrow().as_ref().map(|f| f.overlay)).unwrap();
            LAST_FACE.set(Some((win.0 as isize, Instant::now(), last_input())));
            face(win, false);
            assert!(SHOT.with(|s| s.borrow().is_none()), "not copied again so soon");
            // Another window, behind it.
            let other = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w!("STATIC"), w!("Piko close test 2"), WS_OVERLAPPEDWINDOW, 100, 100, 400, 300, None, None, None, None).expect("window");
            let _ = ShowWindow(other, SW_SHOWNOACTIVATE);
            calm(&[other]);
            std::thread::sleep(OPENING);
            calm(&[other]);
            let _ = ShowWindow(win, SW_HIDE);
            let c = closed(win, 0.2).expect("it fades");
            assert!(!flies(win), "its own transitions are back");
            assert!(IsWindowVisible(overlay).as_bool(), "the copy is on screen");
            // The window in front during the fade is not copied yet: its copy would keep the fading
            // window, and raising the fading copy raises its sibling over that window with it (the
            // closed window shown frozen for seconds).
            LAST_FACE.set(None);
            face(other, true);
            assert!(SHOT.with(|s| s.borrow().is_none()), "not copied while a close fades over it");
            let t = Instant::now();
            while c.step(Instant::now()) {
                assert!(t.elapsed() < Duration::from_secs(2), "the fade ends");
                pump();
            }
            LAST_FACE.set(None);
            face(other, true);
            assert!(SHOT.with(|s| s.borrow().as_ref().is_some_and(|s| s.hwnd == other.0 as isize)), "copied once the fade is over");
            drop(c);
            assert!(!IsWindow(Some(overlay)).as_bool(), "nothing left on screen");
            assert!(closed(win, 0.2).is_none(), "once");
            SHOT.with(|s| s.borrow_mut().take());
            uncalm(other);
            let _ = DestroyWindow(other);
            let _ = DestroyWindow(win);
        }
    }

    /// The drag ghost (Dec 2026): a copy parked behind a window must never be left where the
    /// window was. A drag drops it at its start and copies again where it ends; the copy of a
    /// window no longer in front goes (its process's moves aren't watched any more); a copy is
    /// recycled, not re-created, while its window stays put; and a stale copy is never re-parked.
    #[test]
    #[ignore = "needs an interactive desktop and DWM; shows a small window"]
    fn native_a_copy_never_stays_where_a_dragged_window_was() {
        unsafe {
            let win = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w!("STATIC"), w!("Piko ghost test"), WS_OVERLAPPEDWINDOW, 200, 160, 360, 240, None, None, None, None).expect("window");
            let _ = ShowWindow(win, SW_SHOWNOACTIVATE);
            let pump = || {
                let mut m = MSG::default();
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
                std::thread::sleep(Duration::from_millis(10));
            };
            let copied = |what: &str| {
                let t = Instant::now();
                while FACE.with(|f| f.borrow().as_ref().is_none_or(|f| f.hwnd != win.0 as isize)) || SHOT.with(|s| s.borrow().is_some()) {
                    assert!(t.elapsed() < Duration::from_secs(3), "{what}");
                    pump();
                    face_ready();
                }
                FACE.with(|f| f.borrow().as_ref().map(|f| (f.overlay, f.window))).unwrap()
            };
            calm(&[win]);
            std::thread::sleep(OPENING);
            calm(&[win]);
            LAST_FACE.set(None);
            face(win, true);
            let (overlay, at) = copied("the first copy arrives");
            assert!(IsWindowVisible(overlay).as_bool());

            // Copied again where it stands: the same overlay, only its picture changes.
            LAST_FACE.set(None);
            face(win, true);
            let (again, _) = copied("copied again");
            assert_eq!(again, overlay, "recycled, not a new window");

            // A drag starts: gone at once, before the window has moved a pixel.
            face_moving(win, true);
            assert!(!IsWindow(Some(overlay)).as_bool(), "no copy left at the drag's start");
            LAST_FACE.set(None);
            face(win, true);
            assert!(SHOT.with(|s| s.borrow().is_none()), "nothing copied mid-drag");
            let _ = SetWindowPos(win, None, 520, 300, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER);
            face_moving(win, false);
            let (moved, now) = copied("copied where the drag ended");
            assert_ne!(now, at);
            let mut r = RECT::default();
            let _ = GetWindowRect(moved, &mut r);
            assert!(r.left >= 520 && r.top >= 300, "the new copy is where the window is: {r:?}");

            // Another app in front: the copy goes (its window's moves are no longer watched).
            face_check(GetDesktopWindow());
            assert!(!IsWindow(Some(moved)).as_bool(), "no copy behind a window not in front");

            // A copy whose window moved unseen is dropped, never parked again.
            LAST_FACE.set(None);
            face(win, true);
            let (third, _) = copied("copied once more");
            let _ = SetWindowPos(win, None, 260, 200, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER);
            LAST_FACE.set(Some((win.0 as isize, Instant::now(), last_input())));
            face(win, false);
            assert!(!IsWindow(Some(third)).as_bool(), "a stale copy is dropped, not re-parked");

            // A drag whose end never arrived: another window in front clears it.
            face_moving(win, true);
            face_check(GetDesktopWindow());
            assert_eq!(MOVING.get(), 0, "a lost drag end doesn't stop every later copy");

            drop_face();
            uncalm(win);
            let _ = DestroyWindow(win);
        }
    }

    /// The whole genie on the real compositor, with windows this test owns: a minimize flies,
    /// keeps its copy, the copy flies back out and asks for the restore once, and nothing is left
    /// on screen afterwards.
    #[test]
    #[ignore = "needs an interactive desktop and DWM; shows a small window flying for a second"]
    fn native_a_window_flies_in_and_back_out() {
        flies_in_and_back_out(false);
    }

    /// The same with the Scale effect.
    #[test]
    #[ignore = "needs an interactive desktop and DWM; shows a small window flying for a second"]
    fn native_a_window_scales_in_and_back_out() {
        flies_in_and_back_out(true);
    }

    fn flies_in_and_back_out(scale: bool) {
        unsafe {
            let make = |x: i32, y: i32, w: i32, h: i32, title: windows::core::PCWSTR| {
                let h = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w!("STATIC"), title, WS_OVERLAPPEDWINDOW, x, y, w, h, None, None, None, None).expect("window");
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                h
            };
            let win = make(120, 120, 320, 200, w!("Piko genie test"));
            let dock = make(400, 700, 200, 60, w!("Piko genie test dock"));
            let pump = || {
                let mut m = MSG::default();
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
                std::thread::sleep(Duration::from_millis(8));
            };
            for _ in 0..10 {
                pump();
            }
            assert!(calm(&[win]), "a window only just shown keeps its open animation");
            assert!(!flies(win));
            std::thread::sleep(OPENING);
            calm(&[win]);
            assert!(flies(win), "a window of our own can lose its transitions");
            remember(win);
            let screen = monitor_rect(MonitorFromWindow(win, MONITOR_DEFAULTTONEAREST)).expect("display");
            let slot = rect(480, 700, 520, 740);
            let _ = ShowWindow(win, SW_MINIMIZE);
            let (from, frame) = rect_before_minimize(win).expect("where it was");
            let mut f = Flight::minimize(win, from, frame, slot, Place { screen, edge: 0, behind: dock, scale }, 0.3).expect("minimize flight");
            let (overlay, stand) = (f.overlay, f.stand);
            let t = Instant::now();
            while f.step(Instant::now()) {
                assert!(t.elapsed() < Duration::from_secs(3), "the flight ends");
                pump();
            }
            for _ in 0..30 {
                pump(); // the PNG of the full copy
            }
            f.keep_snapshot();
            drop(f);
            assert!(!IsWindow(Some(overlay)).as_bool() && stand.is_none_or(|s| !IsWindow(Some(s)).as_bool()), "nothing left on screen");
            assert!(has_snapshot(win), "the copy is kept for the way back");
            let snap = snapshot_for_restore(win).expect("still where it was minimized");
            let mut f = Flight::restore(win, snap, slot, Place { screen, edge: 0, behind: dock, scale }, 0.3).expect("restore flight");
            let (mut asked, t) = (0, Instant::now());
            loop {
                let going = f.step(Instant::now());
                asked += f.take_restore(!going) as u32;
                if !going {
                    break;
                }
                assert!(t.elapsed() < Duration::from_secs(3));
                pump();
            }
            assert_eq!(asked, 1, "the real window is restored exactly once");
            release_all();
            assert!(!flies(win));
            let _ = DestroyWindow(win);
            let _ = DestroyWindow(dock);
        }
    }

    #[test]
    fn genie_timing_follows_the_motion_profile() {
        assert!((seconds(1, 0, 1.0) - 0.35).abs() < 1e-6);
        assert!(seconds(2, 0, 1.0) < seconds(1, 0, 1.0) && seconds(1, 0, 1.0) < seconds(0, 0, 1.0));
        assert!(seconds(1, 3, 1.0) > seconds(1, 0, 1.0), "Calm is slower");
        assert!(seconds(1, 0, 2.0) < seconds(1, 0, 1.0), "the speed slider speeds it up");
    }
}
