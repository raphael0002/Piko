// Adapted from Muelle (https://github.com/crafter-station/Muelle, commit c7ab0b7),
// Copyright (c) 2026 Muelle contributors, used under the MIT License (the same terms as LICENSE).
//! Apps' taskbar progress bars (a browser download, a file copy) on their dock icons, while Piko
//! hides the taskbar. Adapted from Muelle (`crates/muelle-shell/src/taskband.rs`,
//! `apps/dock/src/overlays.rs`; MIT, see THIRD_PARTY_NOTICES.md).
//!
//! Windows has no way to read another app's progress bar. But an app's `ITaskbarList` doesn't talk
//! to the taskbar directly: it sends each call to the window named by the `TaskbandHWND` property
//! of `Shell_TrayWnd`, normally Explorer's task band. Pointing that property at a window of ours
//! brings us the calls (as RetroBar and Cairo do). Only while "Hide Windows taskbar" is on —
//! otherwise the real taskbar would lose them — and it goes back to Explorer when that stops, when
//! Piko quits, and from the watchdog if Piko dies.
//!
//! An app reads the property when it creates its `ITaskbarList`: apps started after Piko reach
//! it; one already running may keep talking to Explorer until restarted.
//!
//! Overlay icons (`SetOverlayIcon`: Slack's or Teams' red dot, an unread count) come the same
//! way and show at the foot of the icon, as on the taskbar.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

const PROPERTY: PCWSTR = w!("TaskbandHWND");
/// The class of the window that takes the calls, so the watchdog can tell a property left behind
/// by a Piko that died.
const WINDOW_CLASS: PCWSTR = w!("PikoTaskband");
/// `ITaskbarList3::SetOverlayIcon`: the button's window in `wParam`, the icon in `lParam` (null
/// removes it). The app may destroy the icon once the message returns: it is copied at once.
const SET_OVERLAY_ICON: u32 = WM_USER + 79;
/// `ITaskbarList3::SetProgressValue`: the button's window in `wParam`, how much is done in
/// `lParam`, scaled to `0..=0xFFFF` whatever the app's own total.
const SET_PROGRESS_VALUE: u32 = WM_USER + 64;
/// `ITaskbarList3::SetProgressState`: the button's window in `wParam`, a `TBPF_*` flag in `lParam`.
const SET_PROGRESS_STATE: u32 = WM_USER + 65;
/// Every `ITaskbarList` call arrives in this range (progress, overlays, thumbnail buttons, tabs);
/// all answered with success, as the hidden taskbar would show none of them.
const CALLS: std::ops::RangeInclusive<u32> = (WM_USER + 50)..=(WM_USER + 100);

/// A progress bar changed (notch window): the docks redraw.
pub const WM_DOCK_PROGRESS: u32 = WM_APP + 99;
static PAINT_PENDING: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Normal,
    Paused,
    Error,
    /// Busy, with no fraction to show.
    Indeterminate,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub state: State,
    /// 0..=1.
    pub fraction: f32,
}

impl Progress {
    /// The bar after `SetProgressState`; `None` once the app removes it (`TBPF_NOPROGRESS`).
    fn with_state(current: Option<Progress>, flags: isize) -> Option<Progress> {
        // TBPF_INDETERMINATE 1, TBPF_NORMAL 2, TBPF_ERROR 4, TBPF_PAUSED 8.
        let state = match flags {
            0 => return None,
            f if f & 1 != 0 => State::Indeterminate,
            f if f & 4 != 0 => State::Error,
            f if f & 8 != 0 => State::Paused,
            _ => State::Normal,
        };
        Some(Progress { state, fraction: current.map_or(0.0, |p| p.fraction) })
    }

    /// The bar after `SetProgressValue`. As on the taskbar, a value shows the bar if it had none
    /// and ends an indeterminate one; a paused or failed bar stays so.
    fn with_value(current: Option<Progress>, raw: isize) -> Progress {
        let state = match current.map(|p| p.state) {
            None | Some(State::Indeterminate) => State::Normal,
            Some(s) => s,
        };
        Progress { state, fraction: raw.clamp(0, 0xFFFF) as f32 / 65535.0 }
    }
}

thread_local! {
    /// Our window while it holds the property, and each app window's bar.
    static WINDOW: RefCell<Option<HWND>> = const { RefCell::new(None) };
    static BARS: RefCell<HashMap<isize, Progress>> = RefCell::new(HashMap::new());
    static OVERLAYS: RefCell<HashMap<isize, Rc<crate::gfx::Image>>> = RefCell::new(HashMap::new());
}

/// Forget bars and overlays of windows that are gone. An app that exits mid-progress never
/// clears them: its busy bar would keep the docks animating (drawing every frame) forever.
pub fn prune() {
    let alive = |h: &isize| unsafe { IsWindow(Some(HWND(*h as *mut _))) }.as_bool();
    BARS.with(|b| b.borrow_mut().retain(|h, _| alive(h)));
    OVERLAYS.with(|o| o.borrow_mut().retain(|h, _| alive(h)));
}

/// The overlay icon of the first of `windows` that has one.
pub fn overlay_of(windows: &[HWND]) -> Option<Rc<crate::gfx::Image>> {
    OVERLAYS.with(|o| {
        let o = o.borrow();
        windows.iter().find_map(|h| o.get(&(h.0 as isize)).cloned())
    })
}

/// Some app shows a busy bar with no fraction: the docks keep drawing to move it.
pub fn animating() -> bool {
    BARS.with(|b| b.borrow().values().any(|p| p.state == State::Indeterminate))
}

/// Where a busy bar's moving part is (0..=1, back and forth once a second and a half).
pub fn sweep() -> f32 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let t = START.get_or_init(Instant::now).elapsed().as_secs_f32() / 1.5;
    let x = t.fract() * 2.0;
    if x > 1.0 { 2.0 - x } else { x }
}

fn changed() {
    if !PAINT_PENDING.swap(true, Ordering::Relaxed) {
        crate::sys::post_raw(WM_DOCK_PROGRESS, 0, 0);
    }
}

/// The bar of the first of `windows` that has one.
pub fn progress_of(windows: &[HWND]) -> Option<Progress> {
    BARS.with(|b| {
        let b = b.borrow();
        windows.iter().find_map(|h| b.get(&(h.0 as isize)).copied())
    })
}

fn tray() -> Option<HWND> {
    unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }.ok()
}

/// Explorer's task band, where the property points when nobody took it.
fn explorer_band(tray: HWND) -> Option<HWND> {
    unsafe extern "system" fn find(h: HWND, found: LPARAM) -> BOOL {
        let mut class = [0u16; 32];
        unsafe {
            let n = GetClassNameW(h, &mut class);
            if String::from_utf16_lossy(&class[..n.max(0) as usize]) == "MSTaskSwWClass" {
                *(found.0 as *mut Option<HWND>) = Some(h);
                return false.into();
            }
        }
        true.into()
    }
    let mut found: Option<HWND> = None;
    unsafe {
        let _ = EnumChildWindows(Some(tray), Some(find), LPARAM(&raw mut found as isize));
    }
    found
}

fn give_back(tray: HWND) {
    if let Some(band) = explorer_band(tray) {
        unsafe {
            let _ = SetPropW(tray, PROPERTY, Some(HANDLE(band.0)));
        }
    }
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let set = |f: &dyn Fn(Option<Progress>) -> Option<Progress>| {
        BARS.with(|b| {
            let mut b = b.borrow_mut();
            let k = wp.0 as isize;
            match f(b.get(&k).copied()) {
                Some(p) => b.insert(k, p),
                None => b.remove(&k),
            };
        });
        changed();
    };
    match msg {
        SET_OVERLAY_ICON => {
            // Copied now: the app may destroy its icon once this returns.
            let img = (lp.0 != 0).then(|| crate::sys::icon_pixels(windows::Win32::UI::WindowsAndMessaging::HICON(lp.0 as *mut _), 64)).flatten();
            OVERLAYS.with(|o| {
                let mut o = o.borrow_mut();
                match img {
                    Some((w, h, px)) => o.insert(wp.0 as isize, Rc::new(crate::gfx::Image::new(w, h, px))),
                    None => o.remove(&(wp.0 as isize)),
                };
            });
            changed();
        }
        SET_PROGRESS_VALUE => set(&|c| Some(Progress::with_value(c, lp.0))),
        SET_PROGRESS_STATE => set(&|c| Progress::with_state(c, lp.0)),
        m if CALLS.contains(&m) => {}
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}

/// Starts taking the taskbar's calls (or takes them again after Explorer restarted, when its new
/// taskbar points the property at its own band).
pub fn claim() {
    let Some(tray) = tray() else { return };
    let h = WINDOW.with(|w| *w.borrow()).or_else(|| {
        let h = unsafe {
            let inst = GetModuleHandleW(None).ok()?;
            let wc = WNDCLASSW { lpfnWndProc: Some(proc_), hInstance: inst.into(), lpszClassName: WINDOW_CLASS, ..Default::default() };
            RegisterClassW(&wc);
            // A plain hidden top-level window: apps SendMessage to it from their own process.
            CreateWindowExW(WS_EX_TOOLWINDOW, WINDOW_CLASS, w!(""), WS_POPUP, 0, 0, 0, 0, None, None, Some(inst.into()), None).ok()?
        };
        WINDOW.with(|w| *w.borrow_mut() = Some(h));
        Some(h)
    });
    if let Some(h) = h {
        unsafe {
            if GetPropW(tray, PROPERTY).0 != h.0 {
                let _ = SetPropW(tray, PROPERTY, Some(HANDLE(h.0)));
            }
        }
    }
}

/// Gives the calls back to Explorer and forgets every bar.
pub fn release() {
    let Some(h) = WINDOW.with(|w| w.borrow_mut().take()) else { return };
    let had = BARS.with(|b| std::mem::take(&mut *b.borrow_mut())).len() + OVERLAYS.with(|o| std::mem::take(&mut *o.borrow_mut())).len();
    if let Some(tray) = tray() {
        if unsafe { GetPropW(tray, PROPERTY) }.0 == h.0 {
            give_back(tray);
        }
    }
    unsafe {
        let _ = DestroyWindow(h);
    }
    if had > 0 {
        crate::sys::post_raw(WM_DOCK_PROGRESS, 0, 0);
    }
}

/// The repaint for `WM_DOCK_PROGRESS`.
pub fn painted() {
    PAINT_PENDING.store(false, Ordering::Relaxed);
}

/// From the watchdog: gives the property back to Explorer if a Piko left it pointing at a window
/// that is gone or is ours; another taskbar replacement holding it is left alone.
pub fn restore_after_exit() {
    let Some(tray) = tray() else { return };
    let held = HWND(unsafe { GetPropW(tray, PROPERTY) }.0);
    let stale = held.is_invalid() || !unsafe { IsWindow(Some(held)) }.as_bool() || {
        let mut class = [0u16; 32];
        let n = unsafe { GetClassNameW(held, &mut class) };
        String::from_utf16_lossy(&class[..n.max(0) as usize]) == "PikoTaskband"
    };
    if stale {
        give_back(tray);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_follows_the_taskbars_rules() {
        let p = Progress::with_value(None, 0x7FFF);
        assert_eq!(p.state, State::Normal);
        assert!((p.fraction - 0.5).abs() < 0.001);
        let paused = Progress::with_state(Some(p), 8).unwrap();
        assert_eq!(paused.state, State::Paused);
        assert_eq!(Progress::with_value(Some(paused), 0xFFFF).state, State::Paused, "a value keeps a paused bar paused");
        let busy = Progress::with_state(None, 1).unwrap();
        assert_eq!(Progress::with_value(Some(busy), 10).state, State::Normal, "a value ends an indeterminate bar");
        assert_eq!(Progress::with_state(Some(p), 0), None, "TBPF_NOPROGRESS removes it");
        assert_eq!(Progress::with_value(None, 0x1_0000).fraction, 1.0);
    }

    #[test]
    #[ignore = "gives the live taskbar's property back to Explorer if a Piko left it"]
    fn native_give_back() {
        restore_after_exit();
        let tray = tray().expect("a taskbar");
        let held = HWND(unsafe { GetPropW(tray, PROPERTY) }.0);
        assert_eq!(Some(held), explorer_band(tray), "Explorer's band holds it");
    }

    /// The real path: an app's ITaskbarList3 reaches our window through the property, and the
    /// property goes back to Explorer after.
    #[test]
    #[ignore = "points the live taskbar's calls at Piko for a moment and back"]
    fn native_an_apps_progress_reaches_us_and_the_taskbar_gets_it_back() {
        use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
        use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList, TBPF_NOPROGRESS, TBPF_PAUSED};
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let tray = tray().expect("a taskbar");
            let before = GetPropW(tray, PROPERTY);
            // An app's window with a taskbar button, far off screen.
            let app = CreateWindowExW(WS_EX_APPWINDOW, w!("STATIC"), w!("Piko progress test"), WS_OVERLAPPEDWINDOW, -4000, -4000, 200, 100, None, None, None, None).expect("window");
            let _ = ShowWindow(app, SW_SHOWNOACTIVATE);
            let pump = || {
                let mut m = MSG::default();
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&m);
                }
            };
            claim();
            // As a browser does: a taskbar list made after Piko took the calls.
            let list: ITaskbarList3 = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER).expect("taskbar list");
            let _ = list.HrInit();
            let _ = list.SetProgressValue(app, 30, 100);
            pump();
            let got = progress_of(&[app]);
            let _ = list.SetProgressState(app, TBPF_PAUSED);
            pump();
            let paused = progress_of(&[app]);
            let _ = list.SetProgressState(app, TBPF_NOPROGRESS);
            pump();
            let gone = progress_of(&[app]).is_none();
            // As Slack does: an unread dot, then none.
            let icon = LoadIconW(None, IDI_INFORMATION).expect("icon");
            let _ = list.SetOverlayIcon(app, icon, w!("3 unread"));
            pump();
            let dot = overlay_of(&[app]).map(|i| (i.w, i.h));
            let _ = list.SetOverlayIcon(app, HICON::default(), None);
            pump();
            let undotted = overlay_of(&[app]).is_none();
            let _ = list.SetProgressState(app, windows::Win32::UI::Shell::TBPF_INDETERMINATE);
            pump();
            let busy = animating();
            // Always given back before anything is checked.
            release();
            let after = GetPropW(tray, PROPERTY);
            let _ = DestroyWindow(app);
            let got = got.expect("the call came to us");
            assert!((got.fraction - 0.3).abs() < 0.01);
            assert_eq!(paused.map(|p| p.state), Some(State::Paused));
            assert!(gone, "a removed bar goes");
            assert!(dot.is_some_and(|(w, h)| w > 0 && h > 0), "the overlay icon reached us");
            assert!(undotted, "a removed overlay goes");
            assert!(busy, "a busy bar keeps the dock drawing");
            assert!(!animating() && overlay_of(&[app]).is_none(), "released: nothing left over");
            assert_eq!(after.0, before.0, "Explorer has its calls back");
        }
    }
}
