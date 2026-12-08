//! Open zoom: an app opened from the dock has its first window grow out of its icon — a
//! translucent tile carrying the icon zooms from the dock slot to the window and fades as it
//! lands. The compositor runs the whole animation; Perch only creates and later drops it.
//!
//! Nothing is captured: the window is already there under the tile, opening with Windows' own
//! animation, so the tile only has to say where it came from.

use std::time::{Duration, Instant};

use windows::core::{h, Interface, Result};
use windows::Foundation::TimeSpan;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{CompositionEasingFunction, CompositionObject, Compositor, ContainerVisual};
use windows::UI::Color;
use windows::Win32::Foundation::{HWND, RECT};
use windows_numerics::{Vector2, Vector3};

use super::flight;

/// How long a click waits for its app's window (slow apps, a splash screen first).
pub const WAIT: Duration = Duration::from_secs(15);
/// The zoom before the motion profile re-times it.
pub const SECONDS: f32 = 0.34;
/// The icon never grows past this (DIPs): a big blurry icon reads as a glitch.
const ICON_MAX: f32 = 128.0;
/// The tile is fully there until this point, then fades out as the window takes over.
const FADE_FROM: f32 = 0.55;
const OPACITY: f32 = 0.85;

/// A click on a dock icon that launched something: waiting for the window it opens.
pub struct Pending {
    pub key: String,
    pub since: Instant,
    /// The icon on screen (x, y, w, h in pixels) when clicked.
    pub from: [f32; 4],
    /// The app's windows at the click; the first one not among them is the new one.
    pub known: Vec<isize>,
    /// The icon as premultiplied BGRA (w, h, pixels), if it was loaded.
    pub icon: Option<(u32, u32, Vec<u8>)>,
}

impl Pending {
    pub fn expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.since) > WAIT
    }

    /// The first of `windows` (front to back) that the click didn't know.
    pub fn new_window(&self, windows: &[HWND]) -> Option<HWND> {
        windows.iter().copied().find(|h| !self.known.contains(&(h.0 as isize)))
    }
}

/// A zoom on screen; its overlay goes when it is dropped.
pub struct Zoom {
    overlay: HWND,
    _target: DesktopWindowTarget,
    until: Instant,
}

impl Zoom {
    /// Still playing.
    pub fn step(&self, now: Instant) -> bool {
        now < self.until
    }
}

impl Drop for Zoom {
    fn drop(&mut self) {
        flight::destroy(self.overlay);
    }
}

/// Where the tile and the icon are at the start and the end, relative to the overlay:
/// (offset, size) for each end.
#[derive(Debug, PartialEq)]
struct Ends {
    tile: [([f32; 2], [f32; 2]); 2],
    icon: [([f32; 2], [f32; 2]); 2],
    radius: f32,
}

fn ends(from: [f32; 4], to: RECT, screen: RECT, scale: f32) -> Ends {
    let (sx, sy) = (screen.left as f32, screen.top as f32);
    let (tw, th) = ((to.right - to.left) as f32, (to.bottom - to.top) as f32);
    let start = [from[0] - sx, from[1] - sy];
    let end = [to.left as f32 - sx, to.top as f32 - sy];
    // The icon stays square: from the slot's size to at most ICON_MAX, never bigger than a third
    // of the window, never smaller than it was.
    let i0 = from[2].min(from[3]);
    let i1 = (ICON_MAX * scale).min(tw.min(th) / 3.0).max(i0);
    let centre = |o: [f32; 2], w: f32, h: f32, s: f32| [o[0] + (w - s) / 2.0, o[1] + (h - s) / 2.0];
    Ends {
        tile: [(start, [from[2], from[3]]), (end, [tw, th])],
        icon: [(centre(start, from[2], from[3], i0), [i0, i0]), (centre(end, tw, th, i1), [i1, i1])],
        radius: 10.0 * scale,
    }
}

/// Plays the zoom from `from` (the icon, screen pixels) to window `to`'s frame, on an overlay
/// over `screen` right under the dock window `behind`. `dark` picks the tile's tint.
#[allow(clippy::too_many_arguments)]
pub fn open(from: [f32; 4], to: HWND, icon: Option<&(u32, u32, Vec<u8>)>, screen: RECT, behind: HWND, seconds: f32, scale: f32, dark: bool) -> Option<Zoom> {
    let target_rect = flight::frame_bounds(to)?;
    if from[2] < 1.0 || from[3] < 1.0 {
        return None;
    }
    let comp = crate::gfx::compositor().ok()?;
    let (overlay, target, root) = flight::create_overlay(&comp, screen)?;
    if build(&comp, &root, ends(from, target_rect, screen, scale), icon, seconds, dark).is_err() {
        flight::destroy(overlay);
        return None;
    }
    flight::show_overlay(overlay, behind);
    Some(Zoom { overlay, _target: target, until: Instant::now() + Duration::from_secs_f32(seconds + 0.05) })
}

fn build(comp: &Compositor, root: &ContainerVisual, e: Ends, icon: Option<&(u32, u32, Vec<u8>)>, seconds: f32, dark: bool) -> Result<()> {
    let duration = TimeSpan { Duration: (seconds * 1e7) as i64 };
    // Fast out of the icon, a long soft landing.
    let ease: CompositionEasingFunction = comp.CreateCubicBezierEasingFunction(Vector2 { X: 0.16, Y: 1.0 }, Vector2 { X: 0.3, Y: 1.0 })?.cast()?;
    let v2 = |p: [f32; 2]| Vector2 { X: p[0], Y: p[1] };
    let move2 = |obj: &CompositionObject, name: &windows::core::HSTRING, a: [f32; 2], b: [f32; 2]| -> Result<()> {
        let anim = comp.CreateVector2KeyFrameAnimation()?;
        anim.SetDuration(duration)?;
        anim.InsertKeyFrame(0.0, v2(a))?;
        anim.InsertKeyFrameWithEasingFunction(1.0, v2(b), &ease)?;
        obj.StartAnimation(name, &anim)
    };

    // The tile: a rounded rectangle whose geometry grows (not scaled, so its corners stay round).
    let shape_visual = comp.CreateShapeVisual()?;
    shape_visual.SetRelativeSizeAdjustment(Vector2 { X: 1.0, Y: 1.0 })?;
    let geo = comp.CreateRoundedRectangleGeometry()?;
    geo.SetCornerRadius(Vector2 { X: e.radius, Y: e.radius })?;
    geo.SetOffset(v2(e.tile[0].0))?;
    geo.SetSize(v2(e.tile[0].1))?;
    let shape = comp.CreateSpriteShapeWithGeometry(&geo)?;
    let (fill, edge) = if dark {
        (Color { A: 70, R: 255, G: 255, B: 255 }, Color { A: 90, R: 255, G: 255, B: 255 })
    } else {
        (Color { A: 46, R: 20, G: 24, B: 32 }, Color { A: 60, R: 0, G: 0, B: 0 })
    };
    shape.SetFillBrush(&comp.CreateColorBrushWithColor(fill)?)?;
    shape.SetStrokeBrush(&comp.CreateColorBrushWithColor(edge)?)?;
    shape.SetStrokeThickness(1.0)?;
    shape_visual.Shapes()?.Append(&shape)?;
    root.Children()?.InsertAtTop(&shape_visual)?;
    let g: CompositionObject = geo.cast()?;
    move2(&g, h!("Offset"), e.tile[0].0, e.tile[1].0)?;
    move2(&g, h!("Size"), e.tile[0].1, e.tile[1].1)?;

    // The icon rides in the middle of the tile, growing evenly.
    if let Some((w, hgt, px)) = icon.filter(|i| i.0 > 0 && i.1 > 0 && i.2.len() >= (i.0 * i.1 * 4) as usize) {
        let surface = crate::gfx::image_surface(*w, *hgt, px)?;
        let brush = comp.CreateSurfaceBrushWithSurface(&surface)?;
        brush.SetStretch(windows::UI::Composition::CompositionStretch::Uniform)?;
        let sprite = comp.CreateSpriteVisual()?;
        sprite.SetBrush(&brush)?;
        let at = |p: [f32; 2]| Vector3 { X: p[0], Y: p[1], Z: 0.0 };
        sprite.SetOffset(at(e.icon[0].0))?;
        sprite.SetSize(Vector2 { X: e.icon[0].1[0], Y: e.icon[0].1[1] })?;
        root.Children()?.InsertAtTop(&sprite)?;
        let anim = comp.CreateVector3KeyFrameAnimation()?;
        anim.SetDuration(duration)?;
        anim.InsertKeyFrame(0.0, at(e.icon[0].0))?;
        anim.InsertKeyFrameWithEasingFunction(1.0, at(e.icon[1].0), &ease)?;
        sprite.StartAnimation(h!("Offset"), &anim)?;
        let s: CompositionObject = sprite.cast()?;
        move2(&s, h!("Size"), e.icon[0].1, e.icon[1].1)?;
    }

    // Fully there for the flight, then gone as it lands.
    let fade = comp.CreateScalarKeyFrameAnimation()?;
    fade.SetDuration(duration)?;
    fade.InsertKeyFrame(0.0, OPACITY)?;
    fade.InsertKeyFrame(FADE_FROM, OPACITY)?;
    fade.InsertKeyFrameWithEasingFunction(1.0, 0.0, &comp.CreateLinearEasingFunction()?)?;
    root.StartAnimation(h!("Opacity"), &fade)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
        RECT { left: l, top: t, right: r, bottom: b }
    }

    #[test]
    fn the_tile_runs_from_the_icon_to_the_window_in_overlay_space() {
        let screen = rect(-1920, 0, 0, 1080); // a display left of the main one
        let e = ends([-1000.0, 1000.0, 48.0, 48.0], rect(-1500, 100, -700, 700), screen, 1.0);
        assert_eq!(e.tile[0], ([920.0, 1000.0], [48.0, 48.0]));
        assert_eq!(e.tile[1], ([420.0, 100.0], [800.0, 600.0]));
    }

    #[test]
    fn the_icon_stays_square_centred_and_capped() {
        let screen = rect(0, 0, 2560, 1440);
        let e = ends([100.0, 1300.0, 64.0, 64.0], rect(400, 200, 1600, 1000), screen, 1.5);
        assert_eq!(e.icon[0], ([100.0, 1300.0], [64.0, 64.0]));
        let (o, s) = e.icon[1];
        assert_eq!(s, [192.0, 192.0], "128 DIPs at 150 %");
        assert_eq!([o[0] + s[0] / 2.0, o[1] + s[1] / 2.0], [1000.0, 600.0], "centred on the window");
        // A tiny window: a third of it, but never smaller than the icon was.
        let e = ends([0.0, 0.0, 48.0, 48.0], rect(0, 0, 120, 90), screen, 1.0);
        assert_eq!(e.icon[1].1, [48.0, 48.0]);
    }

    #[test]
    fn a_click_waits_only_for_a_window_it_did_not_know() {
        let p = Pending { key: "i1".into(), since: Instant::now(), from: [0.0; 4], known: vec![10, 20], icon: None };
        let hw = |v: isize| HWND(v as *mut _);
        assert_eq!(p.new_window(&[hw(10), hw(20)]), None);
        assert_eq!(p.new_window(&[hw(30), hw(10)]), Some(hw(30)));
        assert!(!p.expired(Instant::now()));
        assert!(p.expired(Instant::now() + WAIT + Duration::from_millis(1)));
    }

    /// A zoom from a fake icon to a window this test owns: its overlay sits over the screen, the
    /// tile is drawn, and dropping it removes the overlay. Needs a desktop.
    /// `PERCH_ZOOM_SECONDS` slows it down for a screenshot.
    #[test]
    #[ignore]
    fn native_the_zoom_plays_on_an_overlay_and_leaves_nothing() {
        use windows::core::w;
        use windows::Win32::UI::WindowsAndMessaging::*;
        unsafe {
            let win = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w!("STATIC"), w!("Perch zoom test"), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 400, 200, 640, 420, None, None, None, None).expect("window");
            let seconds: f32 = std::env::var("PERCH_ZOOM_SECONDS").ok().and_then(|v| v.parse().ok()).unwrap_or(0.34);
            let screen = flight::monitor_rect(windows::Win32::Graphics::Gdi::MonitorFromWindow(win, windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONEAREST)).expect("display");
            let icon = (2u32, 2u32, vec![255u8; 16]); // a white square
            let from = [screen.left as f32 + 200.0, screen.bottom as f32 - 90.0, 56.0, 56.0];
            let z = open(from, win, Some(&icon), screen, HWND_TOPMOST, seconds, 1.0, true).expect("a zoom");
            let overlay = FindWindowW(w!("PerchGenie"), None).expect("its overlay");
            assert!(IsWindowVisible(overlay).as_bool());
            let ex = GetWindowLongW(overlay, GWL_EXSTYLE) as u32;
            assert!(ex & WS_EX_TRANSPARENT.0 != 0 && ex & WS_EX_NOACTIVATE.0 != 0, "click-through, never focused");
            let mut m = MSG::default();
            let end = Instant::now() + Duration::from_secs_f32(seconds + 0.1);
            while z.step(Instant::now()) || Instant::now() < end {
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = DispatchMessageW(&m);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(!z.step(Instant::now()), "it ends");
            drop(z);
            assert!(FindWindowW(w!("PerchGenie"), None).is_err(), "no overlay left");
            let _ = DestroyWindow(win);
        }
    }
}
