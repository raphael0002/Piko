//! Hiding docks and menu bars: what covers each display, and the pointer at a screen edge bringing
//! a hidden one out and putting it away again. Both use this, so they behave the same.
//!
//! One thread reads the pointer while something hides (and sleeps while nothing does). It doesn't
//! depend on messages or hooks: a window strip at the edge gets no mouse messages under another
//! topmost window or while hidden, and Windows silently drops a slow low-level hook and never
//! calls it over an elevated app. Asking for the pointer always answers, in about a microsecond.
//!
//! Orders repeat until the window reports (`watch`) that it obeyed, so one lost to a busy App, an
//! open menu or a race never leaves a dock stuck on screen or off it.

use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{MonitorFromWindow, HMONITOR, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_RUNNING_D3D_FULL_SCREEN};
use windows::Win32::UI::WindowsAndMessaging::*;

// ---------------- the pointer at the edge ----------------

/// Posted to a watched window: `WPARAM` 1 the pointer asks for it, 0 the pointer is done with it.
pub const WM_EDGE: u32 = WM_APP + 120;

/// How long the pointer rests at the edge before what hides there comes out: long enough that
/// crossing the edge does nothing, too short to feel like waiting.
pub const WAIT_MS: u32 = 120;
/// At the top of a window, over something to click (a browser's tabs): time to click it first.
const WAIT_CONTENT_MS: u32 = 180;
/// Over a window's own minimize, maximize and close buttons: a little longer, but these sit right
/// where the bar's clock and icons are, so a hand going there mustn't feel ignored.
const WAIT_BUTTONS_MS: u32 = 300;
/// After a click at the edge: it was for what's there.
const WAIT_CLICKED_MS: u32 = 600;
/// The pointer has been away this long: it hides.
const LEAVE_MS: u32 = 200;
/// An order not obeyed yet is repeated this often, and the window under the pointer asked again.
const AGAIN_MS: u64 = 100;
/// Rows of pixels past the first that count as the edge, and how far a resting hand may drift.
// ponytail: where another display lies beyond the edge the pointer isn't stopped there, so it has
// to be rested on these rows by hand; widen ENTER for shared edges if anyone stacks displays.
const ENTER: i32 = 2;
const DRIFT: i32 = 4;
/// How often the pointer is read: near an edge or on what came out, elsewhere, and once it has been
/// still for `STILL_MS`.
const TICK: Duration = Duration::from_millis(15);
const TICK_FAR: Duration = Duration::from_millis(30);
const TICK_STILL: Duration = Duration::from_millis(60);
const NEAR: i32 = 200;
const STILL_MS: u64 = 1000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side {
    Top,
    Bottom,
    Left,
    Right,
}

/// A dock or bar that is hiding, or out only for the pointer (screen pixels).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Zone {
    pub side: Side,
    pub screen: RECT,
    /// Where it is while out: the pointer in here (or at the edge) keeps it.
    pub keep: RECT,
    pub wait_ms: u32,
    /// It is out (or on its way): watched for the pointer leaving, not arriving.
    pub out: bool,
    /// Over an app in full screen.
    pub full: bool,
}

impl Zone {
    /// Rows between `p` and this zone's edge; `None` on another display.
    fn depth(&self, p: POINT) -> Option<i32> {
        let s = self.screen;
        inside(s, p).then(|| match self.side {
            Side::Top => p.y - s.top,
            Side::Bottom => s.bottom - 1 - p.y,
            Side::Left => p.x - s.left,
            Side::Right => s.right - 1 - p.x,
        })
    }
}

fn inside(r: RECT, p: POINT) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

/// The pointer near an edge being watched.
#[derive(Clone, Copy)]
struct Pointer {
    at: POINT,
    /// A mouse button is down.
    held: bool,
    /// Apps that hide the pointer (games, a playing video) aren't asking for a dock.
    visible: bool,
}

/// What lies under the pointer at the edge.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Under {
    Nothing,
    Content,
    Buttons,
    /// A game's own full screen: drawing over it could minimize or stutter it.
    Game,
}

/// The pointer's visit to (or absence from) one zone.
#[derive(Default)]
struct Visit {
    out: bool,
    since: Option<u64>,
    clicked: bool,
    sent: Option<u64>,
    asked: Option<(u64, Under)>,
}

impl Visit {
    /// One look at the pointer at `now` (ms): `Some(true)` bring it out, `Some(false)` put it away.
    fn step(&mut self, z: &Zone, p: Pointer, now: u64, under: impl FnOnce() -> Under) -> Option<bool> {
        if z.out != self.out {
            *self = Visit { out: z.out, ..Default::default() }; // it obeyed (or moved for another reason)
        }
        let depth = z.depth(p.at);
        if z.out {
            if inside(z.keep, p.at) || depth.is_some_and(|d| d <= DRIFT) {
                self.since = None;
                return None;
            }
        } else {
            let reach = if self.since.is_some() { DRIFT } else { ENTER };
            if depth.is_none_or(|d| d > reach) || (z.full && !p.visible) {
                *self = Visit::default();
                return None;
            }
            if p.held {
                (self.since, self.clicked) = (Some(now), true); // using what's there
                return None;
            }
        }
        let rested = now - *self.since.get_or_insert(now);
        if rested < (if z.out { LEAVE_MS } else { z.wait_ms }) as u64 || self.sent.is_some_and(|t| now < t + AGAIN_MS) {
            return None;
        }
        if !z.out {
            let under = match self.asked {
                Some((t, u)) if now < t + AGAIN_MS => u,
                _ => self.asked.insert((now, under())).1,
            };
            let wait = match under {
                Under::Game => return None,
                _ if self.clicked => WAIT_CLICKED_MS,
                Under::Buttons => WAIT_BUTTONS_MS,
                Under::Content => WAIT_CONTENT_MS,
                Under::Nothing => 0,
            };
            if rested < wait as u64 {
                return None;
            }
        }
        self.sent = Some(now);
        Some(!z.out)
    }
}

static ZONES: Mutex<Vec<(isize, Zone)>> = Mutex::new(Vec::new());
static WAKE: Condvar = Condvar::new();

/// Window `hwnd` hides: `Some` how it stands now, `None` it doesn't (any more).
pub fn watch(hwnd: HWND, zone: Option<Zone>) {
    let h = hwnd.0 as isize;
    let Ok(mut zones) = ZONES.lock() else { return };
    if zones.iter().find(|z| z.0 == h).map(|z| z.1) == zone {
        return;
    }
    zones.retain(|z| z.0 != h);
    zones.extend(zone.map(|z| (h, z)));
    drop(zones);
    // Tests drive docks by hand: the real pointer must not (the one about the thread starts it).
    if !cfg!(test) {
        start();
    }
    WAKE.notify_one();
}

fn start() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let _ = std::thread::Builder::new().name("piko-edge".into()).spawn(run);
    });
}

fn run() {
    let t0 = Instant::now();
    let mut visits: Vec<(isize, Visit)> = Vec::new();
    let mut last: Option<(POINT, u64)> = None;
    let mut tick = TICK;
    loop {
        let zones = {
            let Ok(g) = ZONES.lock() else { return };
            let Ok(g) = WAKE.wait_while(g, |z| z.is_empty()) else { return };
            let Ok((g, _)) = WAKE.wait_timeout(g, tick) else { return };
            g.clone()
        };
        let now = t0.elapsed().as_millis() as u64;
        // No answer on the secure desktop (locked, a UAC prompt): nobody is asking.
        let Some(at) = position() else { continue };
        if last.is_none_or(|(was, _)| was != at) {
            last = Some((at, now));
        }
        let within = |rows: i32| zones.iter().any(|(_, z)| z.out || z.depth(at).is_some_and(|d| d <= rows));
        let still = last.is_some_and(|(_, t)| now > t + STILL_MS);
        tick = if still { TICK_STILL } else if within(NEAR) { TICK } else { TICK_FAR };
        if !within(DRIFT) {
            visits.clear(); // nowhere near: nothing more to ask
            continue;
        }
        let p = pointer(at);
        visits.retain(|v| zones.iter().any(|z| z.0 == v.0));
        for (h, z) in &zones {
            let i = visits.iter().position(|v| v.0 == *h).unwrap_or_else(|| {
                visits.push((*h, Visit::default()));
                visits.len() - 1
            });
            if let Some(show) = visits[i].1.step(z, p, now, || under(z, p.at)) {
                unsafe {
                    let _ = PostMessageW(Some(HWND(*h as *mut _)), WM_EDGE, WPARAM(show as usize), LPARAM(0));
                }
            }
        }
    }
}

#[cfg(test)]
static TEST_POINTER: Mutex<Option<(i32, i32)>> = Mutex::new(None);

/// A made-up pointer for one test at a time; gone with the value.
#[cfg(test)]
pub struct TestPointer(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

#[cfg(test)]
pub fn test_pointer(at: (i32, i32)) -> TestPointer {
    static ONE: Mutex<()> = Mutex::new(());
    let p = TestPointer(ONE.lock().unwrap_or_else(|e| e.into_inner()));
    p.to(at);
    start();
    p
}

#[cfg(test)]
impl TestPointer {
    pub fn to(&self, at: (i32, i32)) {
        *TEST_POINTER.lock().unwrap() = Some(at);
    }
}

#[cfg(test)]
impl Drop for TestPointer {
    fn drop(&mut self) {
        *TEST_POINTER.lock().unwrap() = None;
    }
}

#[cfg(test)]
fn position() -> Option<POINT> {
    (*TEST_POINTER.lock().ok()?).map(|(x, y)| POINT { x, y })
}

#[cfg(test)]
fn pointer(at: POINT) -> Pointer {
    Pointer { at, held: false, visible: true }
}

#[cfg(not(test))]
fn position() -> Option<POINT> {
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p) }.ok().map(|()| p)
}

#[cfg(not(test))]
fn pointer(at: POINT) -> Pointer {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON};
    let mut ci = CURSORINFO { cbSize: std::mem::size_of::<CURSORINFO>() as u32, ..Default::default() };
    let visible = unsafe { GetCursorInfo(&mut ci) }.is_ok() && ci.flags == CURSOR_SHOWING;
    let held = [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].iter().any(|k| unsafe { GetAsyncKeyState(k.0 as i32) } < 0);
    Pointer { at, held, visible }
}

/// What the pointer at `p` would otherwise be used for. Asks the window there, with a timeout (a
/// hung app answers nothing): only ever on this module's thread, and only once the pointer rests.
fn under(z: &Zone, p: POINT) -> Under {
    if z.full {
        let game = unsafe { SHQueryUserNotificationState() }.is_ok_and(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN);
        return if game { Under::Game } else { Under::Nothing };
    }
    if z.side != Side::Top {
        return Under::Nothing;
    }
    unsafe {
        let h = WindowFromPoint(p);
        if h.is_invalid() || matches!(class_of(h).as_str(), "Progman" | "WorkerW" | "SHELLDLL_DefView" | "SysListView32") {
            return Under::Nothing;
        }
        let mut r = 0usize;
        let lp = LPARAM(((p.y as u16 as isize) << 16) | (p.x as u16 as isize));
        let ok = SendMessageTimeoutW(h, WM_NCHITTEST, WPARAM(0), lp, SMTO_ABORTIFHUNG, 50, Some(&mut r)).0 != 0;
        match r as u32 {
            _ if !ok => Under::Nothing,
            HTCLOSE | HTMAXBUTTON | HTMINBUTTON | HTHELP | HTSYSMENU => Under::Buttons,
            HTCLIENT => Under::Content,
            _ => Under::Nothing, // the caption, a border
        }
    }
}

/// Whether a dock or bar that hides is out anyway.
#[derive(Default, Debug)]
pub struct Tuck {
    /// Out for the pointer (or because it was in use), until the pointer leaves it.
    pub peek: bool,
    pub hides: bool,
}

impl Tuck {
    /// Whether it should be out. `hides`: it should be out of the way now; `busy`: it's in use
    /// (its menu is open, something is dragged over it); `over`: the pointer is on it, so it
    /// doesn't vanish from under it.
    pub fn out(&mut self, hides: bool, busy: bool, over: bool) -> bool {
        self.peek = hides && (self.peek || busy || (over && !self.hides));
        self.hides = hides;
        !hides || self.peek
    }
}

// ---------------- what covers a display ----------------

/// The app window in front on a display, and whether it is in full screen there.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cover {
    pub front: HWND,
    pub full: bool,
}

/// How long the answer for a display the foreground window isn't on is good for: moving a window
/// asks many times a second, and finding the topmost window means going through all of them.
const COVER_TTL: Duration = Duration::from_millis(250);

thread_local! {
    /// (display, foreground window, when, the topmost app window there).
    static TOPS: std::cell::RefCell<Vec<(isize, isize, Instant, HWND)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// What covers `mon`: the foreground window where that is an app's on this display, else (focus is
/// on another display, the desktop, a flyout or Piko) the topmost app window there. So a dock
/// doesn't come and go as the focus moves between displays.
pub fn cover(mon: HMONITOR) -> Cover {
    let fg = unsafe { GetForegroundWindow() };
    let here = |w: HWND| unsafe { MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST) } == mon && is_app(w);
    let front = if here(fg) {
        fg
    } else {
        TOPS.with_borrow_mut(|c| {
            let (m, f) = (mon.0 as isize, fg.0 as isize);
            if let Some(e) = c.iter().find(|e| e.0 == m && e.1 == f && e.2.elapsed() < COVER_TTL) {
                return e.3;
            }
            let top = app_windows().into_iter().find(|w| here(*w) && !crate::dock::apps::on_other_desktop(*w)).unwrap_or_default();
            c.retain(|e| e.0 != m);
            c.push((m, f, Instant::now(), top));
            top
        })
    };
    Cover { front, full: crate::sys::window_fullscreen_on(front, mon) }
}

/// An app's own window, up on screen: not the desktop, the shell's flyouts or Piko's.
fn is_app(w: HWND) -> bool {
    if w.is_invalid() || unsafe { IsIconic(w) }.as_bool() || !crate::dock::apps::is_app_window(w) {
        return false;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(w, Some(&mut pid)) };
    pid != std::process::id() && !matches!(class_of(w).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Windows.UI.Core.CoreWindow" | "XamlExplorerHostIslandWindow" | "TopLevelWindowForOverflowXamlIsland")
}

/// The app windows on screen, front to back.
pub fn app_windows() -> Vec<HWND> {
    unsafe extern "system" fn each(w: HWND, l: LPARAM) -> windows::core::BOOL {
        if crate::dock::apps::is_app_window(w) {
            unsafe { &mut *(l.0 as *mut Vec<HWND>) }.push(w);
        }
        true.into()
    }
    let mut v: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

pub fn class_of(h: HWND) -> String {
    let mut c = [0u16; 64];
    let n = unsafe { GetClassNameW(h, &mut c) }.max(0) as usize;
    String::from_utf16_lossy(&c[..n])
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: RECT = RECT { left: 2560, top: -159, right: 5120, bottom: 1441 };

    fn dock(out: bool) -> Zone {
        Zone { side: Side::Bottom, screen: SCREEN, keep: RECT { left: 3000, top: 1340, right: 4600, bottom: 1441 }, wait_ms: WAIT_MS, out, full: false }
    }

    fn bar(out: bool) -> Zone {
        Zone { side: Side::Top, keep: RECT { bottom: -159 + 45, ..SCREEN }, ..dock(out) }
    }

    fn at(x: i32, y: i32) -> Pointer {
        Pointer { at: POINT { x, y }, held: false, visible: true }
    }

    /// When (ms) the order comes with the pointer held at `p` from 0, looking every 15 ms.
    fn after(v: &mut Visit, z: &Zone, p: Pointer, u: Under) -> Option<u64> {
        (0..200).map(|i| i * 15).find(|t| v.step(z, p, *t, || u).is_some())
    }

    #[test]
    fn anywhere_along_the_whole_edge_brings_it_out() {
        for x in [2560, 2561, 2900, 3800, 5000, 5119] {
            for (z, y) in [(dock(false), 1440), (dock(false), 1439), (bar(false), -159)] {
                let t = after(&mut Visit::default(), &z, at(x, y), Under::Nothing).unwrap_or_else(|| panic!("nothing at {x},{y}"));
                assert!((120..=135).contains(&t), "{t} ms at {x},{y}");
            }
        }
        for (side, x) in [(Side::Left, 2560), (Side::Right, 5119)] {
            assert!(after(&mut Visit::default(), &Zone { side, ..dock(false) }, at(x, 300), Under::Nothing).is_some());
        }
        // Not the edge, and not another display's.
        for p in [at(3800, 1430), at(2559, 1439), at(100, 1440)] {
            assert_eq!(after(&mut Visit::default(), &dock(false), p, Under::Nothing), None);
        }
    }

    #[test]
    fn crossing_the_edge_does_nothing_and_a_shaky_hand_still_counts() {
        let (z, mut v) = (dock(false), Visit::default());
        for t in 0..20 {
            // Touches the edge for a moment, then is well off it, over and over.
            assert_eq!(v.step(&z, at(3000, if t % 4 == 0 { 1440 } else { 1400 }), t * 30, || Under::Nothing), None);
        }
        let mut v = Visit::default();
        assert!((0..20).any(|t| v.step(&z, at(3000, if t % 2 == 0 { 1440 } else { 1437 }), t * 15, || Under::Nothing) == Some(true)));
    }

    #[test]
    fn an_order_repeats_until_it_is_obeyed() {
        let (mut v, p) = (Visit::default(), at(3000, 1440));
        let n = (0..100).filter(|i| v.step(&dock(false), p, i * 15, || Under::Nothing) == Some(true)).count();
        assert!((8..=15).contains(&n), "{n} times in 1.5 s");
        // Out, pointer away: told to go until it does, then nothing more.
        let gone = at(3000, 700);
        let n = (100..200).filter(|i| v.step(&dock(true), gone, i * 15, || Under::Nothing) == Some(false)).count();
        assert!((8..=15).contains(&n), "{n} times in 1.5 s");
        assert!((200..300).all(|i| v.step(&dock(false), gone, i * 15, || Under::Nothing).is_none()));
    }

    #[test]
    fn hidden_with_the_pointer_still_at_the_edge_it_comes_back() {
        // The bar was told once per visit and the dock needed a fresh mouse move: either way it
        // stayed gone under a resting pointer.
        let (mut v, p) = (Visit::default(), at(3000, 1440));
        assert!(after(&mut v, &dock(false), p, Under::Nothing).is_some());
        assert_eq!(v.step(&dock(true), p, 3000, || Under::Nothing), None, "out: the edge keeps it");
        assert!((0..20).any(|i| v.step(&dock(false), p, 3015 + i * 15, || Under::Nothing) == Some(true)), "hidden by something else: back");
    }

    #[test]
    fn it_goes_soon_after_the_pointer_leaves_and_stays_while_it_is_there() {
        assert_eq!(after(&mut Visit::default(), &dock(true), at(3500, 1400), Under::Nothing), None, "on it");
        assert_eq!(after(&mut Visit::default(), &dock(true), at(2600, 1438), Under::Nothing), None, "at the edge beside it");
        let t = after(&mut Visit::default(), &dock(true), at(3500, 900), Under::Nothing).unwrap();
        assert!((200..=215).contains(&t), "{t} ms");
        assert!(after(&mut Visit::default(), &dock(true), at(100, 100), Under::Nothing).is_some(), "on another display");
        // Off it for a moment only: it stays.
        let mut v = Visit::default();
        assert!((0..100).all(|i| v.step(&dock(true), at(3500, if i % 8 < 6 { 1300 } else { 1400 }), i * 15, || Under::Nothing).is_none()));
    }

    #[test]
    fn tabs_and_caption_buttons_get_time_for_a_click_but_never_block_it() {
        let wait = |u| after(&mut Visit::default(), &bar(false), at(4000, -159), u).unwrap();
        assert!((120..=135).contains(&wait(Under::Nothing)));
        assert!((180..=280).contains(&wait(Under::Content)));
        assert!((300..=400).contains(&wait(Under::Buttons)));
        assert_eq!(after(&mut Visit::default(), &bar(false), at(4000, -159), Under::Game), None);
        // Along the edge from the close button to the empty caption.
        let mut v = Visit::default();
        assert!((0..19).all(|i| v.step(&bar(false), at(5110, -159), i * 15, || Under::Buttons).is_none()));
        assert!((19..30).any(|i| v.step(&bar(false), at(4000, -159), i * 15, || Under::Nothing) == Some(true)));
    }

    #[test]
    fn a_click_at_the_edge_starts_the_wait_over() {
        let (z, p) = (bar(false), at(4000, -159));
        let mut v = Visit::default();
        assert!((0..40).all(|i| v.step(&z, Pointer { held: true, ..p }, i * 15, || Under::Nothing).is_none()), "never while held");
        let t = (40..200).map(|i| i * 15).find(|t| v.step(&z, p, *t, || Under::Nothing).is_some()).unwrap();
        assert!((1185..=1300).contains(&t), "{t}");
    }

    #[test]
    fn full_screen_asks_for_a_visible_pointer() {
        let z = Zone { full: true, ..bar(false) };
        assert!(after(&mut Visit::default(), &z, at(4000, -159), Under::Nothing).is_some());
        assert_eq!(after(&mut Visit::default(), &z, Pointer { visible: false, ..at(4000, -159) }, Under::Nothing), None, "a game steering with the mouse");
    }

    #[test]
    fn in_use_keeps_it_out_until_the_pointer_is_done() {
        let mut t = Tuck::default();
        assert!(t.out(false, false, false), "nothing covers it");
        assert!(!t.out(true, false, false), "covered: goes");
        t.peek = true;
        assert!(t.out(true, false, false), "asked for");
        t.peek = false;
        assert!(t.out(true, true, false), "the pointer left, but its menu is open");
        assert!(t.out(true, false, false), "the menu closing doesn't snatch it away");
        t.peek = false;
        assert!(!t.out(true, false, true), "done");
        assert!(t.out(false, false, false) && t.out(true, false, true), "covered under the pointer: stays");
        assert!(t.out(false, false, false) && !t.out(true, false, false), "uncovering forgets the visit");
    }

    /// The real thread, a real window and its message queue; only the pointer is made up.
    #[test]
    fn the_watcher_tells_the_window() {
        let h = unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), windows::core::w!("STATIC"), None, WS_POPUP, 0, 0, 1, 1, None, None, None, None) }.unwrap();
        let order = |ms: u64| {
            let (t, mut m) = (Instant::now(), MSG::default());
            while t.elapsed() < Duration::from_millis(ms) {
                if unsafe { PeekMessageW(&mut m, Some(h), WM_EDGE, WM_EDGE, PM_REMOVE) }.as_bool() {
                    return Some((m.wParam.0, t.elapsed().as_millis()));
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            None
        };
        let hand = test_pointer((3000, 700));
        watch(h, Some(dock(false)));
        assert_eq!(order(400), None);
        hand.to((2600, 1440));
        let (what, ms) = order(1000).expect("comes out");
        println!("out after {ms} ms");
        assert!(what == 1 && ms < 300, "{what} after {ms} ms");
        watch(h, Some(dock(true)));
        while order(5).is_some() {}
        assert_eq!(order(400), None, "kept at the edge");
        hand.to((3000, 700));
        let (what, ms) = order(1000).expect("goes");
        println!("away after {ms} ms");
        assert!(what == 0 && ms < 400, "{what} after {ms} ms");
        watch(h, None);
        while order(5).is_some() {}
        hand.to((2600, 1440));
        assert_eq!(order(400), None, "not watched any more");
        unsafe {
            let _ = DestroyWindow(h);
        }
    }
}
