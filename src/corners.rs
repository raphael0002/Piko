//! Hot corners: pushing the pointer into a corner of the screen does something (Task View, the
//! desktop, Start…). A low-level mouse hook on a thread of its own, installed only while some
//! corner has an action: the hook only compares the pointer with a few cached points, and every
//! action runs on that thread outside the hook, so mouse input is never held up.
//!
//! Only real corners count: where two displays meet, the pointer passes on to the other one.
//!
//! The same hook watches the top edge for a hidden menu bar (`Edge`): resting the pointer there
//! brings it back, unless it is on a maximized window's caption buttons.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, MonitorFromPoint, HDC, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_A, VK_D, VK_LBUTTON, VK_N, VK_RBUTTON, VK_TAB};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::store::CornersCfg;

/// What a corner can do, in the order Settings lists them.
pub const ACTIONS: [&str; 8] = ["Nothing", "Task View", "Desktop", "Start", "Notifications", "Quick settings", "Lock", "Turn off the screen"];
/// How close to the corner pixel counts as in it, how far the pointer may drift while the corner
/// charges, and how far it must go after firing before the corner works again (pixels).
const NEAR: i32 = 2;
const STAY: i32 = 16;
const AWAY: i32 = 32;
/// Displays are looked at again at most this often (they rarely change; moves are many).
const DISPLAYS_TTL: Duration = Duration::from_secs(2);
const WM_FIRE: u32 = WM_APP + 1;
/// How long the pointer rests at the top edge before a hidden bar comes back.
const EDGE_MS: u32 = 220;

static RUNNING: Mutex<Option<(u32, std::thread::JoinHandle<()>)>> = Mutex::new(None);
static CFG_NOW: Mutex<Option<CornersCfg>> = Mutex::new(None);
static EDGES: Mutex<Vec<Edge>> = Mutex::new(Vec::new());
static HAS_EDGES: AtomicBool = AtomicBool::new(false);

/// A strip along the top of a display (its top row of pixels) where resting the pointer posts
/// `msg` to window `hwnd`.
#[derive(Clone, Debug, PartialEq)]
pub struct Edge {
    pub hwnd: isize,
    pub strip: RECT,
    pub msg: u32,
}

/// Starts, re-configures or stops the hook for `cfg`.
pub fn configure(cfg: &CornersCfg) {
    if let Ok(mut c) = CFG_NOW.lock() {
        *c = Some(cfg.clone());
    }
    restart();
}

/// The edges watched for a hidden menu bar (none: not watched).
pub fn set_edges(v: Vec<Edge>) {
    let Ok(mut e) = EDGES.lock() else { return };
    if *e == v {
        return;
    }
    let flip = e.is_empty() != v.is_empty();
    HAS_EDGES.store(!v.is_empty(), Ordering::Relaxed);
    *e = v;
    drop(e);
    if flip {
        restart(); // the hook is needed now, or no longer
    }
}

fn restart() {
    stop();
    let cfg = CFG_NOW.lock().ok().and_then(|c| c.clone()).unwrap_or_default();
    if cfg.actions.iter().all(|a| *a == 0) && !HAS_EDGES.load(Ordering::Relaxed) {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let Ok(handle) = std::thread::Builder::new().name("perch-corners".into()).spawn(move || run(cfg, tx)) else { return };
    if let Ok(id) = rx.recv_timeout(Duration::from_secs(2)) {
        if let Ok(mut r) = RUNNING.lock() {
            *r = Some((id, handle));
        }
    }
}

pub fn stop() {
    let Some((id, handle)) = RUNNING.lock().ok().and_then(|mut r| r.take()) else { return };
    unsafe {
        let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0));
    }
    let _ = handle.join();
}

/// A corner of a display, where nothing lies beyond it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Corner {
    at: POINT,
    which: usize,
}

/// The real corners of `displays` (0 top left, 1 top right, 2 bottom left, 3 bottom right): a
/// display's corner counts unless another display continues past it to the side or above / below.
fn corners(displays: &[RECT]) -> Vec<Corner> {
    let on = |x: i32, y: i32| displays.iter().any(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom);
    let mut v = Vec::new();
    for r in displays {
        let pts = [(r.left, r.top, -1, -1), (r.right - 1, r.top, 1, -1), (r.left, r.bottom - 1, -1, 1), (r.right - 1, r.bottom - 1, 1, 1)];
        for (which, (x, y, dx, dy)) in pts.into_iter().enumerate() {
            if !on(x + dx, y) && !on(x, y + dy) {
                v.push(Corner { at: POINT { x, y }, which });
            }
        }
    }
    v
}

/// The corner `p` is in, if any.
fn hit(p: POINT, corners: &[Corner], within: i32) -> Option<Corner> {
    corners.iter().copied().find(|c| (p.x - c.at.x).abs() <= within && (p.y - c.at.y).abs() <= within)
}

/// The corner the pointer is waiting in (or has fired), and whether it fired.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Arm {
    inside: Option<Corner>,
    fired: bool,
}

/// What a pointer move did to a corner.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    /// It just entered one: start waiting (and showing it) there.
    Enter(Corner),
    /// It left before the corner fired: cancel, and the corner works again at once.
    Leave,
}

/// What a pointer move means.
fn moved(arm: &mut Arm, p: POINT, corners: &[Corner]) -> Option<Step> {
    if let Some(c) = arm.inside {
        let off = (p.x - c.at.x).abs().max((p.y - c.at.y).abs());
        if arm.fired {
            if off > AWAY {
                *arm = Arm::default(); // well away: it works again
            }
            return None;
        }
        if off > STAY {
            *arm = Arm::default();
            return Some(Step::Leave);
        }
        return None;
    }
    let c = hit(p, corners, NEAR)?;
    *arm = Arm { inside: Some(c), fired: false };
    Some(Step::Enter(c))
}

thread_local! {
    static CFG: RefCell<CornersCfg> = RefCell::new(CornersCfg::default());
    static ARM: Cell<Arm> = Cell::new(Arm::default());
    /// The corner's delay timer.
    static CORNER_TIMER: Cell<usize> = const { Cell::new(0) };
    /// The edge the pointer rests on: the edge, its timer, and whether it already posted.
    static EDGE_ARM: RefCell<Option<(Edge, usize, bool)>> = const { RefCell::new(None) };
    static DISPLAYS: RefCell<(Vec<Corner>, Option<Instant>)> = const { RefCell::new((Vec::new(), None)) };
    static THREAD: Cell<u32> = const { Cell::new(0) };
}

fn displays() -> Vec<RECT> {
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, l: LPARAM) -> BOOL {
        let v = unsafe { &mut *(l.0 as *mut Vec<RECT>) };
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if unsafe { GetMonitorInfoW(m, &mut mi) }.as_bool() {
            v.push(mi.rcMonitor);
        }
        true.into()
    }
    let mut v: Vec<RECT> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

fn cached_corners() -> Vec<Corner> {
    DISPLAYS.with(|d| {
        let mut d = d.borrow_mut();
        if d.1.is_none_or(|t| t.elapsed() > DISPLAYS_TTL) {
            *d = (corners(&displays()), Some(Instant::now()));
        }
        d.0.clone()
    })
}

/// Only a pointer level with some corner can be in one (or a stale cache, which then refreshes).
fn near_edge(p: POINT) -> bool {
    DISPLAYS.with(|d| {
        let d = d.borrow();
        d.1.is_none_or(|t| t.elapsed() > DISPLAYS_TTL) || d.0.iter().any(|c| (p.x - c.at.x).abs() <= NEAR || (p.y - c.at.y).abs() <= NEAR)
    })
}

/// The edge strip `p` rests on, away from its ends (those are corners).
fn on_edge(p: POINT, edges: &[Edge]) -> Option<Edge> {
    edges.iter().find(|e| p.y >= e.strip.top && p.y < e.strip.bottom && p.x > e.strip.left + NEAR && p.x < e.strip.right - 1 - NEAR).cloned()
}

fn edge_moved(p: POINT) {
    let Some(now) = EDGES.lock().ok().map(|e| on_edge(p, &e)) else { return };
    EDGE_ARM.with(|a| {
        let mut a = a.borrow_mut();
        match (&*a, now) {
            (Some((e, ..)), Some(n)) if *e == n => {}
            (_, Some(n)) => {
                if let Some((_, t, _)) = a.take() {
                    unsafe {
                        let _ = KillTimer(None, t);
                    }
                }
                *a = Some((n, unsafe { SetTimer(None, 0, EDGE_MS, None) }, false));
            }
            (Some(_), None) => {
                if let Some((_, t, _)) = a.take() {
                    unsafe {
                        let _ = KillTimer(None, t);
                    }
                }
            }
            (None, None) => {}
        }
    });
}

/// The edge timer ran out: still there, and not on a caption button? Bring the bar.
fn edge_rested(timer: usize) -> bool {
    EDGE_ARM.with(|a| {
        let mut a = a.borrow_mut();
        let Some((e, t, fired)) = a.as_mut() else { return false };
        if *t != timer {
            return false;
        }
        unsafe {
            let _ = KillTimer(None, timer);
        }
        let mut p = POINT::default();
        let _ = unsafe { GetCursorPos(&mut p) };
        if *fired || on_edge(p, std::slice::from_ref(e)).is_none() {
            return true;
        }
        *fired = true;
        // Asking the window under the pointer may wait on a busy app: never on this thread, which
        // every pointer move in the system waits on.
        let (hwnd, msg) = (e.hwnd, e.msg);
        let _ = std::thread::Builder::new().name("perch-edge".into()).spawn(move || {
            if !caption_button(p) {
                unsafe {
                    let _ = PostMessageW(Some(HWND(hwnd as *mut _)), msg, WPARAM(0), LPARAM(0));
                }
            }
        });
        true
    })
}

/// `p` is on a window's minimize, maximize or close button (a maximized window's sit at the very
/// top). Asked with a timeout: a hung app answers nothing, and then it isn't.
fn caption_button(p: POINT) -> bool {
    unsafe {
        let h = WindowFromPoint(p);
        if h.is_invalid() {
            return false;
        }
        let mut r = 0usize;
        let lp = LPARAM(((p.y as u16 as isize) << 16) | (p.x as u16 as isize));
        let ok = SendMessageTimeoutW(h, WM_NCHITTEST, WPARAM(0), lp, SMTO_ABORTIFHUNG, 50, Some(&mut r)).0 != 0;
        ok && matches!(r as u32, HTCLOSE | HTMAXBUTTON | HTMINBUTTON | HTHELP)
    }
}

unsafe extern "system" fn hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && w.0 as u32 == WM_MOUSEMOVE {
        let p = unsafe { (*(l.0 as *const MSLLHOOKSTRUCT)).pt };
        if HAS_EDGES.load(Ordering::Relaxed) {
            edge_moved(p);
        }
        let mut arm = ARM.get();
        let corners_on = CFG.with(|c| c.borrow().actions.iter().any(|a| *a != 0));
        if corners_on && (arm.inside.is_some() || near_edge(p)) {
            match moved(&mut arm, p, &cached_corners()) {
                Some(Step::Enter(c)) if CFG.with(|f| f.borrow().actions.get(c.which).is_some_and(|a| *a != 0)) => {
                    let delay = CFG.with(|c| c.borrow().delay_ms) as u32;
                    unsafe {
                        if delay == 0 {
                            let _ = PostThreadMessageW(THREAD.get(), WM_FIRE, WPARAM(c.which), LPARAM(0));
                        } else {
                            CORNER_TIMER.set(SetTimer(None, 0, delay, None));
                            crate::cornerhint::post(crate::cornerhint::State::Enter, c.which, c.at, delay as i32);
                        }
                    }
                }
                Some(Step::Leave) => {
                    unsafe {
                        let _ = KillTimer(None, CORNER_TIMER.replace(0));
                    }
                    crate::cornerhint::post(crate::cornerhint::State::Leave, 0, POINT::default(), 0);
                }
                _ => {}
            }
            ARM.set(arm);
        }
    }
    unsafe { CallNextHookEx(None, code, w, l) }
}

fn run(cfg: CornersCfg, ready: std::sync::mpsc::Sender<u32>) {
    CFG.with(|c| *c.borrow_mut() = cfg);
    let id = unsafe { GetCurrentThreadId() };
    THREAD.set(id);
    let mut m = MSG::default();
    unsafe {
        let _ = PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE); // the queue exists before anyone posts
        let Ok(h) = SetWindowsHookExW(WH_MOUSE_LL, Some(hook), None, 0) else { return };
        let _ = ready.send(id);
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            match m.message {
                WM_TIMER if edge_rested(m.wParam.0) => {}
                WM_TIMER => {
                    let _ = KillTimer(None, m.wParam.0);
                    if m.wParam.0 != CORNER_TIMER.get() {
                        continue;
                    }
                    // Still there after the delay?
                    let mut p = POINT::default();
                    let _ = GetCursorPos(&mut p);
                    let arm = ARM.get();
                    if let Some(c) = arm.inside.filter(|c| !arm.fired && hit(p, &[*c], STAY).is_some()) {
                        fire(c);
                    }
                }
                WM_FIRE => {
                    if let Some(c) = ARM.get().inside.filter(|c| c.which == m.wParam.0) {
                        fire(c);
                    }
                }
                _ => {
                    let _ = DispatchMessageW(&m);
                }
            }
        }
        let _ = UnhookWindowsHookEx(h);
    }
}

fn fire(c: Corner) {
    let mut arm = ARM.get();
    if arm.fired {
        return;
    }
    arm.fired = true;
    ARM.set(arm);
    let action = CFG.with(|f| f.borrow().actions.get(c.which).copied().unwrap_or(0));
    // Not while dragging something into the corner.
    let held = unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 || GetAsyncKeyState(VK_RBUTTON.0 as i32) < 0 };
    if action == 0 || held {
        crate::cornerhint::post(crate::cornerhint::State::Leave, 0, POINT::default(), 0);
        return;
    }
    // The checks and the action run elsewhere: this thread must stay free for the hook, which
    // every pointer move in the system waits on.
    let _ = std::thread::Builder::new().name("perch-corner".into()).spawn(move || {
        // Never over a full-screen game or video.
        if crate::sys::fullscreen_on(unsafe { MonitorFromPoint(c.at, MONITOR_DEFAULTTONEAREST) }, HWND::default()) {
            crate::cornerhint::post(crate::cornerhint::State::Leave, 0, POINT::default(), 0);
            return;
        }
        crate::cornerhint::post(crate::cornerhint::State::Fire, c.which, c.at, action as i32);
        run_action(action);
    });
}

fn run_action(action: u8) {
    use crate::sys::win_chord;
    match action {
        1 => win_chord(Some(VK_TAB)),
        2 => win_chord(Some(VK_D)),
        3 => win_chord(None), // the bare Win key: Start (Perch's, when it has its own)
        4 => win_chord(Some(VK_N)),
        5 => win_chord(Some(VK_A)),
        6 => unsafe {
            let _ = windows::Win32::System::Shutdown::LockWorkStation();
        },
        7 => unsafe {
            // SC_MONITORPOWER 2: displays off until the next input.
            let _ = PostMessageW(Some(HWND_BROADCAST), WM_SYSCOMMAND, WPARAM(SC_MONITORPOWER as usize), LPARAM(2));
        },
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
        RECT { left: l, top: t, right: rr, bottom: b }
    }

    #[test]
    fn one_display_has_four_corners() {
        let c = corners(&[r(0, 0, 1920, 1080)]);
        let at: Vec<(i32, i32, usize)> = c.iter().map(|c| (c.at.x, c.at.y, c.which)).collect();
        assert_eq!(at, [(0, 0, 0), (1919, 0, 1), (0, 1079, 2), (1919, 1079, 3)]);
    }

    #[test]
    fn where_two_displays_meet_the_pointer_passes() {
        // Side by side, same height: the inner corners aren't corners.
        let c = corners(&[r(0, 0, 1920, 1080), r(1920, 0, 3840, 1080)]);
        assert_eq!(c.len(), 4);
        assert!(c.iter().all(|c| c.at.x == 0 || c.at.x == 3839));
        // A smaller one to the right, aligned at the top: the pointer slides from its bottom
        // left onto the big one, and from the big one's top right onto it; the big one's bottom
        // right and the small one's outer corners are real.
        let c = corners(&[r(0, 0, 2560, 1440), r(2560, 0, 4480, 1080)]);
        let at: Vec<(i32, i32, usize)> = c.iter().map(|c| (c.at.x, c.at.y, c.which)).collect();
        assert_eq!(at, [(0, 0, 0), (0, 1439, 2), (2559, 1439, 3), (4479, 0, 1), (4479, 1079, 3)]);
    }

    #[test]
    fn the_edge_is_the_top_row_between_the_corners() {
        let e = vec![Edge { hwnd: 1, strip: r(0, 0, 1920, 1), msg: 0 }];
        assert!(on_edge(POINT { x: 960, y: 0 }, &e).is_some());
        assert!(on_edge(POINT { x: 960, y: 1 }, &e).is_none(), "one row only");
        assert!(on_edge(POINT { x: 1, y: 0 }, &e).is_none(), "the corners are the corners'");
        assert!(on_edge(POINT { x: 1918, y: 0 }, &e).is_none());
    }

    #[test]
    fn a_corner_fires_once_until_the_pointer_goes_well_away() {
        let cs = corners(&[r(0, 0, 1920, 1080)]);
        let mut arm = Arm::default();
        let entered = |s: Option<Step>| match s {
            Some(Step::Enter(c)) => Some(c.which),
            _ => None,
        };
        assert_eq!(moved(&mut arm, POINT { x: 500, y: 0 }, &cs), None, "the top edge is not a corner");
        assert_eq!(entered(moved(&mut arm, POINT { x: 1, y: 2 }, &cs)), Some(0));
        arm.fired = true;
        assert_eq!(moved(&mut arm, POINT { x: 0, y: 0 }, &cs), None, "jiggling in it does nothing");
        assert_eq!(moved(&mut arm, POINT { x: 20, y: 20 }, &cs), None);
        assert!(arm.fired, "still near");
        assert_eq!(moved(&mut arm, POINT { x: 200, y: 200 }, &cs), None);
        assert_eq!(arm, Arm::default(), "well away: armed again");
        assert_eq!(entered(moved(&mut arm, POINT { x: 1919, y: 1079 }, &cs)), Some(3));
    }

    #[test]
    fn a_corner_left_before_it_fires_cancels_and_works_again_at_once() {
        let cs = corners(&[r(0, 0, 1920, 1080)]);
        let mut arm = Arm::default();
        assert!(matches!(moved(&mut arm, POINT { x: 0, y: 0 }, &cs), Some(Step::Enter(_))));
        assert_eq!(moved(&mut arm, POINT { x: 10, y: 12 }, &cs), None, "a small drift keeps it charging");
        assert_eq!(moved(&mut arm, POINT { x: 40, y: 5 }, &cs), Some(Step::Leave), "gone: cancelled");
        assert_eq!(arm, Arm::default());
        assert!(matches!(moved(&mut arm, POINT { x: 1, y: 0 }, &cs), Some(Step::Enter(_))), "back in: charging again, no need to go far first");
    }

    /// The hook thread starts only with some action, installs its hook, and stops on request.
    /// The pointer isn't moved. Needs a desktop.
    #[test]
    #[ignore]
    fn native_the_hook_runs_only_while_a_corner_has_an_action() {
        configure(&CornersCfg::default());
        assert!(RUNNING.lock().unwrap().is_none(), "nothing to do: no hook");
        configure(&CornersCfg { actions: [0, 0, 0, 1], delay_ms: 150 });
        assert!(RUNNING.lock().unwrap().is_some(), "hook installed");
        configure(&CornersCfg { actions: [2, 0, 0, 0], delay_ms: 0 });
        assert!(RUNNING.lock().unwrap().is_some(), "replaced");
        let t = Instant::now();
        stop();
        assert!(RUNNING.lock().unwrap().is_none() && t.elapsed() < Duration::from_secs(1), "stops at once");
    }
}
