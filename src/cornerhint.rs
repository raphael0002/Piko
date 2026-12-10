//! What a hot corner shows (`corners`): while the pointer rests in a corner, a soft glow grows
//! out of it and a thin arc fills from one edge to the other in the time the corner waits, so
//! the user sees it is about to act and can still pull away. When it acts, the glow swells and
//! fades and a small label names what it did. Leaving early fades everything at once.
//!
//! The corners' hook thread only posts the state here (`post`); the UI thread builds a few
//! visuals on one click-through overlay and hands every motion to the compositor, so nothing is
//! drawn per frame.

use std::cell::RefCell;

use windows::core::{h, Interface, Result};
use windows::Foundation::TimeSpan;
use windows::UI::Color;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{CompositionEasingFunction, CompositionObject, Compositor, ContainerVisual};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_OPEN, D2D_SIZE_F};
use windows::Win32::Graphics::Direct2D::{D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_SMALL, D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE};
use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::{Vector2, Vector3};

/// Posted to Perch's window by the corners' thread.
pub const WM_CORNER: u32 = WM_APP + 47;

/// The overlay's side and the glow's and arc's radii (DIPs).
const SIDE: f32 = 220.0;
const GLOW: f32 = 110.0;
const ARC: f32 = 30.0;
/// Fade-out when the pointer leaves early, and how long the label stays (ms).
const LEAVE_MS: f32 = 140.0;
const LABEL_MS: f32 = 1100.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Leave = 0,
    Enter = 1,
    Fire = 2,
}

/// From any thread: corner `which` (0 top left … 3 bottom right) at screen point `at`. `arg` is
/// the wait in ms for `Enter`, the action (`corners::ACTIONS`) for `Fire`.
pub fn post(state: State, which: usize, at: POINT, arg: i32) {
    let (wp, lp) = pack(state, which, at, arg);
    crate::sys::post_raw(WM_CORNER, wp, lp);
}

fn pack(state: State, which: usize, at: POINT, arg: i32) -> (usize, isize) {
    let wp = (state as usize) | ((which & 0xff) << 8) | ((at.x as u32 as usize) << 32);
    let lp = (((at.y as u32 as u64) << 32) | arg as u32 as u64) as isize;
    (wp, lp)
}

fn unpack(wp: usize, lp: isize) -> (State, usize, POINT, i32) {
    let state = match wp & 0xff {
        1 => State::Enter,
        2 => State::Fire,
        _ => State::Leave,
    };
    let at = POINT { x: (wp >> 32) as u32 as i32, y: ((lp as u64) >> 32) as u32 as i32 };
    (state, (wp >> 8) & 0xff, at, lp as u32 as i32)
}

/// Inward direction from corner `which`: (+1 right / -1 left, +1 down / -1 up).
fn inward(which: usize) -> (f32, f32) {
    (if which.is_multiple_of(2) { 1.0 } else { -1.0 }, if which < 2 { 1.0 } else { -1.0 })
}

/// The overlay on screen for a corner at `at` (`side` pixels square, the corner pixel included),
/// and the corner's point inside it.
fn placement(which: usize, at: POINT, side: i32) -> (RECT, (f32, f32)) {
    let (dx, dy) = inward(which);
    let left = if dx > 0.0 { at.x } else { at.x + 1 - side };
    let top = if dy > 0.0 { at.y } else { at.y + 1 - side };
    let corner = (if dx > 0.0 { 0.0 } else { side as f32 }, if dy > 0.0 { 0.0 } else { side as f32 });
    (RECT { left, top, right: left + side, bottom: top + side }, corner)
}

struct Hint {
    overlay: HWND,
    _target: DesktopWindowTarget,
    comp: Compositor,
    root: ContainerVisual,
}

impl Drop for Hint {
    fn drop(&mut self) {
        crate::dock::flight::destroy(self.overlay);
    }
}

thread_local! {
    static HINT: RefCell<Option<Hint>> = const { RefCell::new(None) };
    /// Bumped on every state: a hide timer from an older one does nothing.
    static GEN: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    /// Hide timers running: (timer id, the state they belong to).
    static TIMERS: RefCell<Vec<(usize, u32)>> = const { RefCell::new(Vec::new()) };
}

/// A state from the corners' thread (`WM_CORNER`). `motion`: animations allowed.
pub fn on(wp: usize, lp: isize, motion: bool) {
    let (state, which, at, arg) = unpack(wp, lp);
    let gen = GEN.get().wrapping_add(1);
    GEN.set(gen);
    if state == State::Leave {
        fade_out(gen, motion);
        return;
    }
    let mon = unsafe { MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST) };
    // Over a full-screen game or video the corner does nothing, and shows nothing.
    if crate::sys::fullscreen_on(mon, HWND::default()) {
        fade_out(gen, false);
        return;
    }
    let (mut dx, mut dy) = (96u32, 96u32);
    let _ = unsafe { GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) };
    let scale = dx.max(96) as f32 / 96.0;
    if show(state, which, at, arg, scale, motion, gen).is_err() {
        HINT.with(|h| h.borrow_mut().take());
    }
}

/// The overlay, moved to the corner and emptied (made the first time).
fn overlay_at(r: RECT) -> Option<(Compositor, ContainerVisual)> {
    HINT.with(|h| {
        let mut h = h.borrow_mut();
        if h.is_none() {
            let comp = crate::gfx::compositor().ok()?;
            let (overlay, target, root) = crate::dock::flight::create_overlay(&comp, r)?;
            *h = Some(Hint { overlay, _target: target, comp, root });
        }
        let hint = h.as_mut()?;
        unsafe {
            let _ = SetWindowPos(hint.overlay, Some(HWND_TOPMOST), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        let _ = hint.root.Children().and_then(|c| c.RemoveAll());
        let _ = hint.root.StopAnimation(h!("Opacity"));
        let _ = hint.root.SetOpacity(1.0);
        Some((hint.comp.clone(), hint.root.clone()))
    })
}

fn span(ms: f32) -> TimeSpan {
    TimeSpan { Duration: (ms.max(1.0) * 10_000.0) as i64 }
}

fn accent(a: f32) -> Color {
    let c = crate::dock::theme::accent();
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color { A: b(a), R: b(c[0]), G: b(c[1]), B: b(c[2]) }
}

#[allow(clippy::too_many_arguments)]
fn show(state: State, which: usize, at: POINT, arg: i32, scale: f32, motion: bool, gen: u32) -> Result<()> {
    let side = (SIDE * scale).round() as i32;
    let (r, corner) = placement(which, at, side);
    let Some((comp, root)) = overlay_at(r) else { return Err(windows::core::Error::empty()) };
    let (dx, dy) = inward(which);
    let out: CompositionEasingFunction = comp.CreateCubicBezierEasingFunction(Vector2 { X: 0.16, Y: 1.0 }, Vector2 { X: 0.3, Y: 1.0 })?.cast()?;
    let at3 = |x: f32, y: f32| Vector3 { X: x, Y: y, Z: 0.0 };
    let wait = if state == State::Enter { (arg as f32).clamp(1.0, 2000.0) } else { 1.0 };

    // The glow: a radial gradient centred on the corner pixel; only its quarter on screen shows.
    let g = GLOW * scale;
    let glow = comp.CreateSpriteVisual()?;
    glow.SetSize(Vector2 { X: g * 2.0, Y: g * 2.0 })?;
    glow.SetOffset(at3(corner.0 - g, corner.1 - g))?;
    glow.SetCenterPoint(at3(g, g))?;
    let brush = comp.CreateRadialGradientBrush()?;
    let stops = brush.ColorStops()?;
    for (o, a) in [(0.0, 0.7), (0.5, 0.3), (1.0, 0.0)] {
        stops.Append(&comp.CreateColorGradientStopWithOffsetAndColor(o, accent(a))?)?;
    }
    glow.SetBrush(&brush)?;
    root.Children()?.InsertAtTop(&glow)?;

    // The arc: a quarter circle around the corner, from one screen edge to the other.
    let ra = ARC * scale;
    let (cx, cy) = corner;
    let clockwise = dx * dy > 0.0;
    let arc = crate::gfx::path(|s| unsafe {
        s.BeginFigure(Vector2 { X: cx + dx * ra, Y: cy }, D2D1_FIGURE_BEGIN_HOLLOW);
        s.AddArc(&D2D1_ARC_SEGMENT {
            point: Vector2 { X: cx, Y: cy + dy * ra },
            size: D2D_SIZE_F { width: ra, height: ra },
            rotationAngle: 0.0,
            sweepDirection: if clockwise { D2D1_SWEEP_DIRECTION_CLOCKWISE } else { D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE },
            arcSize: D2D1_ARC_SIZE_SMALL,
        });
        s.EndFigure(D2D1_FIGURE_END_OPEN);
    })?;
    let rings = comp.CreateShapeVisual()?;
    rings.SetSize(Vector2 { X: side as f32, Y: side as f32 })?;
    let stroke = |alpha: u8| -> Result<windows::UI::Composition::CompositionSpriteShape> {
        let geo = comp.CreatePathGeometryWithPath(&arc)?;
        let shape = comp.CreateSpriteShapeWithGeometry(&geo)?;
        shape.SetStrokeBrush(&comp.CreateColorBrushWithColor(Color { A: alpha, R: 255, G: 255, B: 255 })?)?;
        shape.SetStrokeThickness(3.0 * scale)?;
        shape.SetStrokeStartCap(windows::UI::Composition::CompositionStrokeCap::Round)?;
        shape.SetStrokeEndCap(windows::UI::Composition::CompositionStrokeCap::Round)?;
        rings.Shapes()?.Append(&shape)?;
        Ok(shape)
    };
    stroke(70)?; // the track
    let fill = stroke(235)?;
    root.Children()?.InsertAtTop(&rings)?;

    let scalar = |obj: &CompositionObject, prop: &windows::core::HSTRING, keys: &[(f32, f32)], ms: f32, ease: Option<&CompositionEasingFunction>| -> Result<()> {
        let a = comp.CreateScalarKeyFrameAnimation()?;
        for &(t, v) in keys {
            match ease {
                Some(e) if t > 0.0 => a.InsertKeyFrameWithEasingFunction(t, v, e)?,
                _ => a.InsertKeyFrame(t, v)?,
            }
        }
        a.SetDuration(span(ms))?;
        obj.StartAnimation(prop, &a)
    };
    let grow = |obj: &CompositionObject, from: f32, to: f32, ms: f32| -> Result<()> {
        let a = comp.CreateVector3KeyFrameAnimation()?;
        a.InsertKeyFrame(0.0, Vector3 { X: from, Y: from, Z: 1.0 })?;
        a.InsertKeyFrameWithEasingFunction(1.0, Vector3 { X: to, Y: to, Z: 1.0 }, &out)?;
        a.SetDuration(span(ms))?;
        obj.StartAnimation(h!("Scale"), &a)
    };
    let gl: CompositionObject = glow.cast()?;
    let geo: CompositionObject = fill.Geometry()?.cast()?;
    let rv: CompositionObject = rings.cast()?;
    match state {
        State::Enter if motion => {
            // Charging: the glow grows in, the arc fills edge to edge in exactly the wait.
            grow(&gl, 0.35, 1.0, wait)?;
            scalar(&gl, h!("Opacity"), &[(0.0, 0.0), (1.0, 1.0)], wait.min(220.0), Some(&out))?;
            scalar(&geo, h!("TrimEnd"), &[(0.0, 0.0), (1.0, 1.0)], wait, None)?;
            scalar(&rv, h!("Opacity"), &[(0.0, 0.0), (1.0, 1.0)], wait.min(120.0), None)?;
        }
        State::Fire => {
            if motion {
                grow(&gl, 1.0, 1.35, 320.0)?;
                scalar(&gl, h!("Opacity"), &[(0.0, 1.0), (1.0, 0.0)], 320.0, Some(&out))?;
                scalar(&rv, h!("Opacity"), &[(0.0, 1.0), (1.0, 0.0)], 160.0, None)?;
            } else {
                glow.SetOpacity(0.0)?;
                rings.SetOpacity(0.0)?;
            }
            label(&comp, &root, which, corner, arg, scale, motion)?;
            hide_after(gen, LABEL_MS);
        }
        _ => {} // no motion: shown as it is, lit, the arc full
    }
    Ok(())
}

/// What the corner did, in a pill just inside it.
fn label(comp: &Compositor, root: &ContainerVisual, which: usize, corner: (f32, f32), action: i32, scale: f32, motion: bool) -> Result<()> {
    let Some(name) = crate::corners::ACTIONS.get(action.max(0) as usize).filter(|_| action > 0) else { return Ok(()) };
    let (surface, w, h) = crate::gfx::label_surface(name, 13.0 * scale, [1.0, 1.0, 1.0, 1.0], [0.08, 0.08, 0.1, 0.82])?;
    let (dx, dy) = inward(which);
    let inset = 14.0 * scale;
    let x = if dx > 0.0 { corner.0 + inset } else { corner.0 - inset - w };
    let y = if dy > 0.0 { corner.1 + inset } else { corner.1 - inset - h };
    let v = comp.CreateSpriteVisual()?;
    v.SetSize(Vector2 { X: w, Y: h })?;
    v.SetOffset(Vector3 { X: x, Y: y, Z: 0.0 })?;
    // Grows out of the pill's side nearest the corner.
    v.SetCenterPoint(Vector3 { X: if dx > 0.0 { 0.0 } else { w }, Y: if dy > 0.0 { 0.0 } else { h }, Z: 0.0 })?;
    v.SetBrush(&comp.CreateSurfaceBrushWithSurface(&surface)?)?;
    root.Children()?.InsertAtTop(&v)?;
    let fade = comp.CreateScalarKeyFrameAnimation()?;
    let t = |ms: f32| ms / LABEL_MS;
    fade.InsertKeyFrame(0.0, 0.0)?;
    fade.InsertKeyFrame(t(if motion { 110.0 } else { 1.0 }), 1.0)?;
    fade.InsertKeyFrame(t(LABEL_MS - 240.0), 1.0)?;
    fade.InsertKeyFrame(1.0, 0.0)?;
    fade.SetDuration(span(LABEL_MS))?;
    v.StartAnimation(h!("Opacity"), &fade)?;
    if motion {
        let pop = comp.CreateVector3KeyFrameAnimation()?;
        pop.InsertKeyFrame(0.0, Vector3 { X: 0.9, Y: 0.9, Z: 1.0 })?;
        let ease = comp.CreateCubicBezierEasingFunction(Vector2 { X: 0.16, Y: 1.0 }, Vector2 { X: 0.3, Y: 1.0 })?;
        pop.InsertKeyFrameWithEasingFunction(1.0, Vector3 { X: 1.0, Y: 1.0, Z: 1.0 }, &ease)?;
        pop.SetDuration(span(260.0))?;
        v.StartAnimation(h!("Scale"), &pop)?;
    }
    Ok(())
}

/// Fades whatever shows and hides the overlay afterwards.
fn fade_out(gen: u32, motion: bool) {
    let shown = HINT.with(|h| {
        let h = h.borrow();
        let Some(hint) = h.as_ref() else { return false };
        if !unsafe { IsWindowVisible(hint.overlay) }.as_bool() {
            return false;
        }
        let faded = motion
            && (|| -> Result<()> {
                let a = hint.comp.CreateScalarKeyFrameAnimation()?;
                a.InsertKeyFrame(1.0, 0.0)?;
                a.SetDuration(span(LEAVE_MS))?;
                hint.root.StartAnimation(h!("Opacity"), &a)
            })()
            .is_ok();
        if !faded {
            let _ = hint.root.SetOpacity(0.0);
        }
        true
    });
    if shown {
        hide_after(gen, if motion { LEAVE_MS } else { 1.0 });
    }
}

/// Hides the overlay in `ms`, unless another state came meanwhile.
fn hide_after(gen: u32, ms: f32) {
    unsafe extern "system" fn tick(_: HWND, _: u32, id: usize, _: u32) {
        unsafe {
            let _ = KillTimer(None, id);
        }
        let due = TIMERS.with(|t| {
            let mut t = t.borrow_mut();
            let i = t.iter().position(|(tid, _)| *tid == id)?;
            Some(t.swap_remove(i).1)
        });
        if due.is_some_and(|g| g == GEN.get()) {
            HINT.with(|h| {
                if let Some(h) = h.borrow().as_ref() {
                    let _ = h.root.Children().and_then(|c| c.RemoveAll());
                    unsafe {
                        let _ = ShowWindow(h.overlay, SW_HIDE);
                    }
                }
            });
        }
    }
    let id = unsafe { SetTimer(None, 0, ms as u32 + 30, Some(tick)) };
    if id != 0 {
        TIMERS.with(|t| t.borrow_mut().push((id, gen)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_survives_the_trip_through_the_message() {
        for (st, which, at, arg) in [(State::Enter, 3, POINT { x: 5119, y: 1440 }, 150), (State::Fire, 1, POINT { x: -1921, y: -159 }, 7), (State::Leave, 0, POINT::default(), 0)] {
            let (wp, lp) = pack(st, which, at, arg);
            let (s2, w2, a2, g2) = unpack(wp, lp);
            assert_eq!((s2, w2, (a2.x, a2.y), g2), (st, which, (at.x, at.y), arg));
        }
    }

    #[test]
    fn the_overlay_sits_inside_the_display_at_its_corner() {
        // Top left of a display at the origin: the overlay starts at the corner pixel.
        let (r, c) = placement(0, POINT { x: 0, y: 0 }, 300);
        assert_eq!((r.left, r.top, r.right, r.bottom, c), (0, 0, 300, 300, (0.0, 0.0)));
        // Bottom right of a 2560 × 1440 display: it ends at the corner pixel, inclusive.
        let (r, c) = placement(3, POINT { x: 2559, y: 1439 }, 300);
        assert_eq!((r.left, r.top, r.right, r.bottom, c), (2260, 1140, 2560, 1440, (300.0, 300.0)));
        // Top right of a display above and right of the main one.
        let (r, c) = placement(1, POINT { x: 5119, y: -159 }, 300);
        assert_eq!((r.left, r.top, r.right, r.bottom, c), (4820, -159, 5120, 141, (300.0, 0.0)));
    }

    #[test]
    fn inward_points_into_the_display() {
        assert_eq!([inward(0), inward(1), inward(2), inward(3)], [(1.0, 1.0), (-1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)]);
    }

    /// Enter, fire and leave on the real compositor with this test's own message loop: the
    /// overlay shows at the corner, click-through and never focused, and hides once done.
    /// Needs a desktop; nothing but Perch's own overlay is touched.
    #[test]
    #[ignore = "shows the corner hint for a second"]
    fn native_the_hint_shows_at_the_corner_and_goes() {
        use std::time::{Duration, Instant};
        let pump = |ms: u64| {
            let end = Instant::now() + Duration::from_millis(ms);
            let mut m = MSG::default();
            while Instant::now() < end {
                while unsafe { PeekMessageW(&mut m, None, 0, 0, PM_REMOVE) }.as_bool() {
                    unsafe { DispatchMessageW(&m) };
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let at = POINT { x: 0, y: 0 };
        let overlay = || HINT.with(|h| h.borrow().as_ref().map(|h| h.overlay)).expect("an overlay");
        // `PERCH_HINT_WAIT` (ms) slows the charge down, for a screenshot.
        let wait: i32 = std::env::var("PERCH_HINT_WAIT").ok().and_then(|v| v.parse().ok()).unwrap_or(150);
        let (wp, lp) = pack(State::Enter, 0, at, wait);
        on(wp, lp, true);
        pump(wait as u64 / 2);
        let o = overlay();
        assert!(unsafe { IsWindowVisible(o) }.as_bool(), "shown while the corner charges");
        let ex = unsafe { GetWindowLongW(o, GWL_EXSTYLE) } as u32;
        assert!(ex & WS_EX_TRANSPARENT.0 != 0 && ex & WS_EX_NOACTIVATE.0 != 0 && ex & WS_EX_TOPMOST.0 != 0, "click-through, never focused, on top");
        let mut r = RECT::default();
        unsafe {
            let _ = GetWindowRect(o, &mut r);
        }
        assert_eq!((r.left, r.top), (0, 0), "at the corner");
        let (wp, lp) = pack(State::Leave, 0, at, 0);
        on(wp, lp, true);
        pump(300);
        assert!(!unsafe { IsWindowVisible(o) }.as_bool(), "gone after leaving early");
        let (wp, lp) = pack(State::Enter, 0, at, wait);
        on(wp, lp, true);
        pump(wait as u64);
        let (wp, lp) = pack(State::Fire, 0, at, 1);
        on(wp, lp, true);
        pump(400);
        assert!(unsafe { IsWindowVisible(overlay()) }.as_bool(), "the label stays a moment");
        pump(LABEL_MS as u64 + 200);
        assert!(!unsafe { IsWindowVisible(overlay()) }.as_bool(), "and goes");
        HINT.with(|h| h.borrow_mut().take());
    }
}
