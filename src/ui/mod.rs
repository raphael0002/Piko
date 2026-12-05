//! Immediate-mode drawing. Reads `App`, records hit rects for the next input.
//!
//! Structure: this file draws the notch itself (shape, collapsed pill, live activities,
//! peeks, the open header) and holds the shared components every page uses; `pages/` has one
//! file per group of modules; `face.rs` is the resting companion. Colours, type, spacing and
//! icons come only from `theme.rs`.
//!
//! Motion vocabulary borrowed from SwiftUI:
//! * blurReplace — content blurs + scales + fades between states
//! * matchedGeometryEffect — the tab highlight slides (and stretches) between tabs
//! * contentTransition(.numericText) — changed digits roll vertically
//! * symbolEffect(.bounce) / replace — icons pop in, play⇄pause morphs

use windows::core::Interface;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;

use crate::app::*;
use crate::gfx::*;
use crate::store::{local_at, mmss, now_ms, Phase};
use crate::theme::{self, ic, mix, with_alpha, BLACK, BLUE, CARD, CYAN, DIM, FAINT, GREEN, ORANGE, PAD, PURPLE, RED, TOP, WHITE, YELLOW};

mod face;
mod pages;

pub const LYRIC_LINE: f32 = 38.0;
pub const TODO_ROWS: usize = 5;
/// Tab bar: button pitch.
pub const TAB_STRIDE: f32 = 40.0;
/// Shelf / screenshot strips: tile pitch, and how many files fit one row before it goes two-row.
pub const TILE_STRIDE: f32 = 84.0;
pub const SHELF_ONE_ROW: usize = 7;
const PANEL_TOP: f32 = TOP - 4.0;
const PANEL_GAP: f32 = 9.0;
const PANEL_SLIDER_H: f32 = 40.0;
const PANEL_ACTION_H: f32 = 54.0;
const PANEL_BODY_H: f32 = 2.0 * (PANEL_SLIDER_H + PANEL_GAP) + PANEL_ACTION_H;
pub const PANEL_CONTROLS_H: f32 = PANEL_TOP + PANEL_BODY_H + 16.0;

/// Seconds for looping animations (spinners, waves). Epoch milliseconds don't fit an f32
/// (it rounds them to ~2 minutes, freezing every wave), so this counts from launch and wraps
/// hourly. ponytail: one invisible phase jump per hour.
fn clock() -> f32 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    (START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64() % 3600.0) as f32
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Multiply the current alpha for the duration of `f`.
fn faded<R>(g: &Gfx, a: f32, f: impl FnOnce() -> R) -> R {
    let old = g.alpha.get();
    g.alpha.set(old * a);
    let r = f();
    g.alpha.set(old);
    r
}

/// Scale around a point for the duration of `f`.
fn scaled<R>(g: &Gfx, s: f32, cx: f32, cy: f32, f: impl FnOnce() -> R) -> R {
    let old = g.push_xf(s, cx, cy, 0.0, 0.0);
    let r = f();
    g.set_xf(old);
    r
}

fn fmt_size(n: u64) -> String {
    let s = n as f64;
    if s < 1e6 { format!("{:.0} KB", (s / 1e3).max(1.0)) } else if s < 1e9 { format!("{:.1} MB", s / 1e6) } else { format!("{:.2} GB", s / 1e9) }
}

fn file_name(p: &str) -> &str {
    p.rsplit(['\\', '/']).find(|s| !s.is_empty()).unwrap_or(p)
}

fn one_line(s: &str, max: usize) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(max).collect()
}

/// "just now", "5 min ago", "2 h ago", "3 d ago".
fn ago(at_ms: i64, now: i64) -> String {
    let m = (now - at_ms).max(0) / 60_000;
    match m {
        0 => "just now".into(),
        1..=59 => format!("{m} min ago"),
        60..=1439 => format!("{} h ago", m / 60),
        _ => format!("{} d ago", m / 1440),
    }
}

/// A QR code on white, pixel-snapped so phones read it instantly. `cy` is its vertical centre;
/// returns (left, size).
fn draw_qr(g: &Gfx, s: f32, (n, mods): &(usize, Vec<bool>), x: f32, cy: f32, side: f32) -> (f32, f32) {
    let n = *n;
    let px = ((side * s) / (n as f32 + 4.0)).floor().max(1.0); // whole physical pixels per module
    let full = px * (n as f32 + 4.0) / s;
    let (qx, qy) = ((x * s).round() / s, ((cy - full / 2.0) * s).round() / s);
    g.fill_rrect(qx, qy, full, full, 10.0, WHITE);
    let m = px / s;
    for row in 0..n {
        let mut col = 0;
        while col < n {
            if mods[row * n + col] {
                let start = col;
                while col < n && mods[row * n + col] {
                    col += 1;
                }
                g.fill_rect(qx + (start as f32 + 2.0) * m, qy + (row as f32 + 2.0) * m, (col - start) as f32 * m, m, BLACK);
            } else {
                col += 1;
            }
        }
    }
    (qx, full)
}

/// Smooth, isolated crests leave the track itself straight. Each layer drifts at its own rate.
#[allow(clippy::too_many_arguments)]
fn media_progress(g: &Gfx, x: f32, y: f32, width: f32, fraction: f32, hover: f32, motion: (f32, f32), accent: Rgba, show_thumb: bool) {
    let (time, play) = motion;
    let played = width * fraction.clamp(0.0, 1.0);
    let head = x + played;
    g.fill_rrect(x, y - 1.25, width, 2.5, 1.25, hex(0xF6F5FF, 0.28));
    if played > 0.0 {
        let peak = (played * 0.12).min(14.0) * play;
        let contrast = if accent[2] > accent[0] { hex(0xEC38B8, 1.0) } else { hex(0x7151FF, 1.0) };
        let layers = [
            (0.56, 0.26, 1.0, 1.05, accent),
            (0.40, 0.29, 0.72, -1.34, mix(accent, contrast, 0.78)),
            (0.70, 0.22, 0.46, 1.75, mix(accent, hex(0xD0E6FF, 1.0), 0.58)),
        ];
        if peak > 0.15 {
            let hill = |u: f32| ((u.clamp(-1.0, 1.0) * std::f32::consts::PI).cos() + 1.0) * 0.5;
            for (i, (center, span, height, speed, color)) in layers.into_iter().enumerate() {
                let phase = time * speed + i as f32 * 1.4;
                let middle = center + phase.sin() * 0.105;
                let amplitude = peak * height * (0.87 + 0.13 * (phase * 1.3).cos());
                if let Some(path) = g.geometry(|sink| unsafe {
                    sink.BeginFigure(v2(x, y), D2D1_FIGURE_BEGIN_FILLED);
                    for n in 1..40 {
                        let t = n as f32 / 40.0;
                        let taper = (t * 18.0).min(1.0) * ((1.0 - t) * 11.0).min(1.0);
                        let crest = hill((t - middle) / span);
                        let ripple = hill((t - 0.18 - phase.cos() * 0.08) / 0.19) * 0.22;
                        sink.AddLine(v2(x + t * played, y - amplitude * (crest + ripple) * taper));
                    }
                    sink.AddLine(v2(head, y));
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                }) {
                    g.fill_gradient(&path, v2(x, y - peak), v2(head, y), [
                        (0.0, with_alpha(mix(color, WHITE, 0.32), 0.95)),
                        (0.54, with_alpha(color, 0.92)),
                        (1.0, with_alpha(mix(color, WHITE, 0.64), 0.86)),
                    ]);
                }
            }
        }
        g.fill_rrect(x, y - 1.4, played, 2.8, (played * 0.5).min(1.4), hex(0xFFF8FF, 0.96));
    }
    if show_thumb {
        let radius = 6.25 + hover;
        g.glow(head, y, 21.0 + 3.0 * hover, with_alpha(accent, 0.84));
        g.circle(head, y, radius, mix(accent, WHITE, 0.12));
        g.stroke_circle(head, y, radius, 1.6, hex(0xFFF9FF, 1.0));
    }
}

/// (main label, secondary label) for text peeks. Also used for sizing.
pub fn peek_text(a: &App, k: &PeekKind) -> (String, String) {
    match k {
        PeekKind::Volume | PeekKind::Brightness => (String::new(), String::new()),
        PeekKind::Caps(on) => ("Caps Lock".into(), if *on { "On" } else { "Off" }.into()),
        PeekKind::Lang(name, code) => (name.clone(), code.clone()),
        PeekKind::Power { charging, pct } => (if *charging { "Charging" } else { "On battery" }.into(), format!("{pct}%")),
        PeekKind::LowBattery(p) => ("Low battery".into(), format!("{p}%")),
        PeekKind::Net { online, name, .. } => (if *online { "Connected" } else { "Disconnected" }.into(), name.clone()),
        PeekKind::Output(n) => (n.clone(), "Connected".into()),
        PeekKind::Reminder(t) => (t.clone(), "Now".into()),
        PeekKind::Focus(m) => (m.clone(), String::new()),
        PeekKind::Track => a.media.as_ref().map(|m| (m.title.clone(), m.artist.clone())).unwrap_or_default(),
        // Calmer notifications: who sent it, then what they said (the app name only as a fallback).
        PeekKind::Note(id) => a
            .notes
            .iter()
            .find(|n| n.id == *id)
            .map(|n| match (n.title.is_empty(), n.body.is_empty()) {
                (false, false) => (n.title.clone(), n.body.clone()),
                (false, true) => (n.title.clone(), n.app.clone()),
                (true, _) => (n.body.clone(), n.app.clone()),
            })
            .unwrap_or_default(),
        PeekKind::Privacy { cam, app } => (if *cam { "Camera in use" } else { "Microphone in use" }.into(), app.clone()),
        PeekKind::Phone(what, detail) | PeekKind::Code(what, detail) => (what.clone(), detail.clone()),
        PeekKind::Event(title, when) => (title.clone(), when.clone()),
        PeekKind::Converted(name, ok) => (name.clone(), if *ok { "On the shelf".into() } else { String::new() }),
        PeekKind::Copied(what, found) => (what.clone(), if *found { "Copied".into() } else { "Try a bigger box".into() }),
        PeekKind::Shot(p) => ("Screenshot saved".into(), file_name(p).to_string()),
        PeekKind::Status(_, _, title, detail) => (title.clone(), detail.clone()),
    }
}

/// Two lines for an alert peek (title, detail), or None for one-line peeks.
pub fn alert_lines(a: &App, k: &PeekKind) -> Option<(String, String)> {
    match k {
        PeekKind::Note(_) | PeekKind::Reminder(_) | PeekKind::Event(..) => {
            let (m, s) = peek_text(a, k);
            Some((m, one_line(&s, 120)))
        }
        // "Focus done · 5 min break" reads better split over the two lines.
        PeekKind::Focus(m) => Some(match m.split_once(" · ") {
            Some((t, d)) => (t.to_string(), d.to_string()),
            None => (m.clone(), "Focus".into()),
        }),
        _ => None,
    }
}

/// Volume glyph that shows the level (0–3 waves), muted shows the cross.
pub fn volume_icon(v: f32, muted: bool) -> char {
    match v {
        _ if muted || v <= 0.001 => ic::MUTE,
        v if v < 0.34 => ic::VOL_1,
        v if v < 0.67 => ic::VOL_2,
        _ => ic::VOL_3,
    }
}

pub fn brightness_icon(v: f32) -> char {
    if v < 0.4 { ic::SUN_LOW } else { ic::SUN }
}

/// Island outline in *pixels* for the composition layer: flat top melting
/// into the screen edge through concave shoulders, round bottom corners.
fn outline(g: &Gfx, s: f32, x0: f32, w: f32, h: f32, r: f32, floating: bool) -> Option<ID2D1PathGeometry> {
    if floating {
        // Floating style: a free-standing capsule, no shoulders melting into the edge.
        let r = r.min(h / 2.0).min(w / 2.0).max(0.0);
        let k = r * 0.448;
        let x1 = x0 + w;
        let p = |x: f32, y: f32| v2(x * s, y * s);
        return g.geometry(|sk| unsafe {
            sk.BeginFigure(p(x0 + r, 0.0), D2D1_FIGURE_BEGIN_FILLED);
            sk.AddLine(p(x1 - r, 0.0));
            sk.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(x1 - k, 0.0), point2: p(x1, k), point3: p(x1, r) });
            sk.AddLine(p(x1, h - r));
            sk.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(x1, h - k), point2: p(x1 - k, h), point3: p(x1 - r, h) });
            sk.AddLine(p(x0 + r, h));
            sk.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(x0 + k, h), point2: p(x0, h - k), point3: p(x0, h - r) });
            sk.AddLine(p(x0, r));
            sk.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(x0, k), point2: p(x0 + k, 0.0), point3: p(x0 + r, 0.0) });
            sk.EndFigure(D2D1_FIGURE_END_CLOSED);
        });
    }
    let f = FLARE.min(h * 0.45);
    let r = r.min(h - f).min(w / 2.0).max(0.0);
    let k = r * 0.448; // cubic circle approximation
    let x1 = x0 + w;
    let p = |x: f32, y: f32| v2(x * s, y * s);
    g.geometry(|sk| unsafe {
        sk.BeginFigure(p(x0 - f, 0.0), D2D1_FIGURE_BEGIN_FILLED);
        sk.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT { point1: p(x0, 0.0), point2: p(x0, f) });
        sk.AddLine(p(x0, h - r));
        sk.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(x0, h - k), point2: p(x0 + k, h), point3: p(x0 + r, h) });
        sk.AddLine(p(x1 - r, h));
        sk.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(x1 - k, h), point2: p(x1, h - k), point3: p(x1, h - r) });
        sk.AddLine(p(x1, f));
        sk.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT { point1: p(x1, 0.0), point2: p(x1 + f, 0.0) });
        sk.EndFigure(D2D1_FIGURE_END_CLOSED);
    })
}

/// Blur transitions only with full motion (reduced motion keeps plain cross-fades).
fn blur_ok(a: &App) -> f32 {
    if a.anim_ok { 1.0 } else { 0.0 }
}

/// Material per state (design reference): a notch attached to the screen edge reads as
/// hardware, so it's opaque black, and open only the faintest frost; the floating style is
/// frosted glass. Windows' transparency effects off, or high contrast: opaque.
/// Returns (tint, how much of the frosted backdrop shows).
fn material(a: &App, rev: f32, floating: bool) -> (Rgba, f32) {
    if !(a.store.settings.glass && a.transparency && !a.high_contrast) {
        return (BLACK, 0.0);
    }
    if floating {
        ([0.05, 0.05, 0.06, 0.58 + 0.06 * smooth(rev)], 1.0)
    } else {
        (mix(BLACK, [0.03, 0.03, 0.035, 0.9], smooth(rev)), smooth(rev))
    }
}

/// Bubble `i` of the minimal presentation, for a notch whose right edge is `x1`:
/// (centre x, centre y, radius). `s` is how far it has split: 0 tucked inside the notch,
/// 1 detached beside it.
pub fn bubble(x1: f32, h: f32, i: usize, s: f32) -> (f32, f32, f32) {
    // Sized from the closed notch, never from a shell growing into a peek or page.
    let h = h.min(40.0);
    let full = ((h - 6.0) / 2.0).max(6.0);
    let gap = 9.0;
    let home = x1 - full - 2.0;
    let out = x1 + gap + full + i as f32 * (2.0 * full + gap);
    // It grows as it leaves and shrinks as it's absorbed, like a drop.
    let r = full * (0.45 + 0.55 * s.clamp(0.0, 1.0));
    (home + (out - home) * s, h / 2.0, r)
}

/// A neck joins a bubble to what it split from while they're closer than this (DIPs). Less
/// than the detached gap, so the neck pinches off just before the bubble settles.
const NECK: f32 = 8.0;

/// The notch outline plus the bubbles splitting off it, joined by thinning necks while they're
/// close (the Dynamic Island's gooey split), in pixels for the composition layer.
#[allow(clippy::too_many_arguments)]
fn notch_shape(g: &Gfx, s: f32, x0: f32, w: f32, h: f32, r: f32, floating: bool, splits: [f32; 2]) -> Option<ID2D1Geometry> {
    let mut geo: ID2D1Geometry = outline(g, s, x0, w, h, r, floating)?.cast().ok()?;
    let p = |x: f32, y: f32| v2(x * s, y * s);
    let x1 = x0 + w;
    let mut edge = x1;
    for (i, sp) in splits.into_iter().enumerate() {
        if sp < 0.01 {
            continue;
        }
        let (cx, cy, br) = bubble(x1, h, i, sp);
        let circle = g.geometry(|k| unsafe {
            k.BeginFigure(p(cx - br, cy), D2D1_FIGURE_BEGIN_FILLED);
            let arc = |to: windows_numerics::Vector2| D2D1_ARC_SEGMENT { point: to, size: D2D_SIZE_F { width: br * s, height: br * s }, rotationAngle: 0.0, sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE, arcSize: D2D1_ARC_SIZE_SMALL };
            k.AddArc(&arc(p(cx + br, cy)));
            k.AddArc(&arc(p(cx - br, cy)));
            k.EndFigure(D2D1_FIGURE_END_CLOSED);
        })?;
        geo = g.union(&geo, &circle.cast().ok()?)?;
        let (xa, xb) = (edge - 2.0, cx - br + 2.0);
        let dist = (cx - br) - edge;
        if dist < NECK && xb > xa {
            // Thickness falls off as the bubble pulls away; the middle pinches like a liquid.
            let t = 2.0 * br * 0.8 * (1.0 - dist.max(0.0) / NECK).powi(2);
            if t > 0.6 {
                let mid = (xa + xb) / 2.0;
                if let Some(neck) = g.geometry(|k| unsafe {
                    k.BeginFigure(p(xa, cy - t / 2.0), D2D1_FIGURE_BEGIN_FILLED);
                    k.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT { point1: p(mid, cy - t * 0.12), point2: p(xb, cy - t / 2.0) });
                    k.AddLine(p(xb, cy + t / 2.0));
                    k.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT { point1: p(mid, cy + t * 0.12), point2: p(xa, cy + t / 2.0) });
                    k.EndFigure(D2D1_FIGURE_END_CLOSED);
                }) {
                    geo = g.union(&geo, &neck.cast().ok()?)?;
                }
            }
        }
        edge = cx + br;
    }
    Some(geo)
}

/// The activity's colour for the closed notch's key line (None: no line).
fn key_color(a: &App) -> Option<Rgba> {
    if let Some(p) = &a.peek {
        return match &p.kind {
            PeekKind::Power { charging: true, .. } => Some(GREEN),
            PeekKind::LowBattery(_) => Some(RED),
            PeekKind::Code(..) | PeekKind::Phone(..) => Some(BLUE),
            PeekKind::Reminder(_) | PeekKind::Focus(_) => Some(ORANGE),
            PeekKind::Event(..) => Some(BLUE),
            PeekKind::Track => a.art.as_ref().map(|_| a.accent),
            PeekKind::Status(_, t, ..) => Some(tone_color(*t)),
            _ => None,
        };
    }
    match a.live().first()? {
        Live::Transfer | Live::Download => Some(BLUE),
        Live::Run | Live::Stopwatch => Some(CYAN),
        Live::Timer => Some(YELLOW),
        Live::Focus => Some(if matches!(a.focus.phase, Phase::Short | Phase::Long) { GREEN } else { ORANGE }),
        Live::Meeting | Live::Game => Some(GREEN),
        Live::Lyric | Live::Media => a.art.as_ref().map(|_| a.accent),
    }
}

/// Edges of the notch, drawn into the content (which is clipped to the shape, so a 2 DIP
/// stroke shows as a 1 DIP inner line):
/// * high contrast: a solid white border, always;
/// * attached and closed: a hairline key line down the sides and along the bottom in the
///   activity's colour (never along the top, which melts into the screen edge);
/// * floating glass: a rim light, bright along the top and fading downward.
#[allow(clippy::too_many_arguments)]
fn edges(a: &App, g: &Gfx, x0: f32, w: f32, h: f32, rev: f32, floating: bool, glass: f32) {
    let r = a.r.value;
    if a.high_contrast {
        if let Some(line) = side_line(g, x0, w, h, r, if floating { 0.0 } else { FLARE.min(h * 0.45) }, 1.25) {
            g.stroke_geom(&line, 2.5, WHITE);
        }
        return;
    }
    if floating && glass > 0.01 {
        // Rim light: a hairline just inside the edge, bright on top, fading down.
        if let Some(o) = outline(g, 1.0, x0 + 0.75, w - 1.5, h - 1.5, (r - 0.75).max(0.0), true) {
            let o2 = g.push_xf(1.0, 0.0, 0.0, 0.0, 0.75);
            g.stroke_gradient(&o, 1.0, 0.0, h * 0.7, hex(0xFFFFFF, 0.28), hex(0xFFFFFF, 0.0));
            g.set_xf(o2);
        }
    }
    let k = (1.0 - rev * 2.5).clamp(0.0, 1.0) * a.cfade.value.clamp(0.0, 1.0);
    let Some(c) = key_color(a).filter(|_| k > 0.01 && !floating) else { return };
    // Key line: a 1 DIP hairline just inside the sides and bottom, rising out of nothing at the
    // shoulders (gradient), so there's no hard start and nothing for the content clip to cut.
    let f = FLARE.min(h * 0.45);
    if let Some(line) = side_line(g, x0, w, h, r, f, 0.75) {
        g.stroke_gradient(&line, 1.0, f, h, with_alpha(c, 0.0), with_alpha(c, 0.7 * k));
    }
}

/// The notch's sides and bottom (not its top, which melts into the screen edge), inset by `d`
/// so a stroke of width 2·d sits entirely inside the shape.
fn side_line(g: &Gfx, x0: f32, w: f32, h: f32, r: f32, top: f32, d: f32) -> Option<ID2D1PathGeometry> {
    let f = FLARE.min(h * 0.45);
    let r = (r.min(h - f).min(w / 2.0) - d).max(0.0);
    let q = r * 0.448;
    let (x0, x1, b) = (x0 + d, x0 + w - d, h - d);
    g.geometry(|s| unsafe {
        s.BeginFigure(v2(x0, top), D2D1_FIGURE_BEGIN_HOLLOW);
        s.AddLine(v2(x0, b - r));
        s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: v2(x0, b - q), point2: v2(x0 + q, b), point3: v2(x0 + r, b) });
        s.AddLine(v2(x1 - r, b));
        s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: v2(x1 - q, b), point2: v2(x1, b - q), point3: v2(x1, b - r) });
        s.AddLine(v2(x1, top));
        s.EndFigure(D2D1_FIGURE_END_OPEN);
    })
}

/// Draw one frame. Returns false if the surface couldn't be opened.
pub fn draw(app: &mut App) -> bool {
    let mut hits = std::mem::take(&mut app.hits);
    hits.clear();
    let ok = {
        let a: &App = app;
        let g = &a.gfx;
        if !g.begin(a.scale) {
            false
        } else {
            let (w, h) = (a.w.value.max(0.5), a.h.value.max(0.5));
            let rev = a.reveal.value.clamp(0.0, 1.0);
            let x0 = CX - w / 2.0 + a.wobble.value;
            // Expand stretch: while the width overshoots its target, the height gives a little
            // (at most 3 %) and recovers with the same spring. Never with reduced motion.
            let squash = if a.anim_ok && a.w.target > 1.0 { ((a.w.value - a.w.target) / a.w.target).clamp(0.0, 0.03) } else { 0.0 };
            let h = h * (1.0 - squash);
            let floating = a.store.settings.floating;
            let (tint, glass) = material(a, rev, floating);
            let splits = [a.split[0].value.clamp(0.0, 1.3), a.split[1].value.clamp(0.0, 1.3)];
            // (the sign of the scale slot keys the shape cache on the style too)
            if let Some(key) = g.shape_changed([x0, w, h, a.r.value, if floating { -a.scale } else { a.scale }, splits[0], splits[1]], tint) {
                if let Some(geo) = notch_shape(g, a.scale, x0, w, h, a.r.value, floating, splits) {
                    if g.set_shape(&geo, tint, glass).is_ok() {
                        g.shape_applied(key);
                    }
                }
            }
            if w > 1.0 && h > 1.0 {
                edges(a, g, x0, w, h, rev, floating, glass);
                let ca = (1.0 - rev * 2.5).clamp(0.0, 1.0) * a.cfade.value.clamp(0.0, 1.0);
                if ca > 0.003 {
                    g.alpha.set(ca);
                    g.blurred((1.0 - ca) * 6.0 * blur_ok(a), || compact(a, g, x0, w, h));
                }
                // Content follows the shell closely (reference: 30–80 ms behind), never an empty box.
                let ea = ((rev - 0.08) / 0.92).clamp(0.0, 1.0);
                if ea > 0.003 {
                    let e = smooth(ea);
                    let (tw, th) = a.page_size(a.page);
                    let l = CX - tw / 2.0;
                    // content.in: content follows the shell, scale 0.92 → 1 and blur 8 → 0.
                    let base = g.push_xf(0.92 + 0.08 * e, CX, 0.0, 0.0, -8.0 * (1.0 - e));
                    let mut ui = Ui { a, g, hits: &mut hits, live: a.expanded && ea > 0.6, clip: None, tip: None, fade: Default::default(), layered: false, bounds: [l, 0.0, tw, th] };
                    g.blurred((1.0 - e) * 8.0 * blur_ok(a), || {
                        g.alpha.set(e);
                        ui.header(l, tw);
                        let pf = a.pfade.value.clamp(0.0, 1.0);
                        if let Some(pp) = a.prev_page.filter(|_| pf < 0.98) {
                            // blurReplace: outgoing page grows a little, blurs and fades.
                            let (pw, ph) = a.page_size(pp);
                            let live = std::mem::replace(&mut ui.live, false);
                            g.alpha.set(e * (1.0 - pf));
                            scaled(g, 1.0 + 0.04 * pf, CX, TOP, || g.blurred(pf * 10.0 * blur_ok(a), || ui.page(pp, CX - pw / 2.0, pw, ph)));
                            ui.live = live;
                        }
                        g.alpha.set(e * pf);
                        scaled(g, 0.96 + 0.04 * pf, CX, TOP, || g.blurred((1.0 - pf) * 10.0 * blur_ok(a), || ui.page(a.page, l, tw, th)));
                        g.alpha.set(e);
                        ui.draw_tip();
                    });
                    g.set_xf(base);
                }
            }
            true
        }
    };
    app.hits = hits;
    app.gfx.apply_bars(app.scale);
    ok
}

// ---------------- glyphs that are drawn, not from the icon font ----------------
// Transport controls are a deliberate filled set (larger than the outline icons, as on iOS);
// the battery shows its level. Everything else is Segoe Fluent Icons (theme::ic).

fn fill_poly(g: &Gfx, pts: &[(f32, f32)], round: f32, c: Rgba) {
    if let Some(geo) = g.geometry(|s| unsafe {
        s.BeginFigure(v2(pts[0].0, pts[0].1), D2D1_FIGURE_BEGIN_FILLED);
        for p in &pts[1..] {
            s.AddLine(v2(p.0, p.1));
        }
        s.EndFigure(D2D1_FIGURE_END_CLOSED);
    }) {
        g.fill_geom(&geo, c);
        if round > 0.0 {
            g.stroke_geom(&geo, round, c); // round joins soften the corners
        }
    }
}

fn play_glyph(g: &Gfx, cx: f32, cy: f32, s: f32, c: Rgba) {
    let (hw, hh) = (s * 0.44, s * 0.5);
    fill_poly(g, &[(cx - hw * 0.75, cy - hh), (cx + hw * 1.1, cy), (cx - hw * 0.75, cy + hh)], s * 0.16, c);
}

fn pause_glyph(g: &Gfx, cx: f32, cy: f32, s: f32, c: Rgba) {
    let (bw, gap) = (s * 0.3, s * 0.2);
    g.fill_rrect(cx - gap / 2.0 - bw, cy - s / 2.0, bw, s, bw * 0.35, c);
    g.fill_rrect(cx + gap / 2.0, cy - s / 2.0, bw, s, bw * 0.35, c);
}

fn skip_glyph(g: &Gfx, cx: f32, cy: f32, s: f32, dir: f32, c: Rgba) {
    let (w, h) = (s * 0.5, s * 0.36);
    for i in [-1.0, 0.0] {
        let bx = cx + dir * (i * w + w * 0.5) - dir * w * 0.5;
        fill_poly(g, &[(bx - dir * w * 0.5, cy - h), (bx + dir * w * 0.5, cy), (bx - dir * w * 0.5, cy + h)], s * 0.12, c);
    }
}

fn battery_icon(g: &Gfx, x: f32, cy: f32, pct: u8, charging: bool) {
    let (w, h) = (24.0, 12.0);
    let y = cy - h / 2.0;
    g.stroke_rrect(x, y, w, h, 4.0, 1.2, hex(0xFFFFFF, 0.42));
    g.fill_rrect(x + w + 1.2, cy - 2.4, 2.0, 4.8, 1.0, hex(0xFFFFFF, 0.42));
    let c = if charging { GREEN } else if pct <= 20 { RED } else { WHITE };
    g.fill_rrect(x + 2.2, y + 2.2, ((w - 4.4) * pct as f32 / 100.0).max(2.0), h - 4.4, 2.0, c);
    if charging {
        // The bolt, cut out of the fill like iOS: dark rim, white core.
        g.icon(ic::BOLT, x + w / 2.0 + 0.6, cy + 0.6, 11.5, hex(0x000000, 0.85));
        g.icon(ic::BOLT, x + w / 2.0, cy, 9.5, WHITE);
    }
}

/// Moon disc with the lit part for a cycle fraction (0 new, 0.5 full).
pub fn moon_glyph(g: &Gfx, cx: f32, cy: f32, r: f32, age: f64, lit: Rgba) {
    g.circle(cx, cy, r, hex(0xFFFFFF, 0.1));
    let illum = (1.0 - (2.0 * std::f64::consts::PI * age).cos()) / 2.0;
    if illum < 0.01 {
        return;
    }
    if illum > 0.99 {
        return g.circle(cx, cy, r, lit);
    }
    let waxing = age < 0.5;
    let crescent = illum < 0.5;
    let rx = (r as f64 * (2.0 * std::f64::consts::PI * age).cos().abs()) as f32;
    let (top, bot) = (v2(cx, cy - r), v2(cx, cy + r));
    let limb = if waxing { D2D1_SWEEP_DIRECTION_CLOCKWISE } else { D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE };
    // Terminator bulges toward the lit limb for a crescent, away for gibbous.
    let term = match (waxing, crescent) {
        (true, true) | (false, false) => D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
        _ => D2D1_SWEEP_DIRECTION_CLOCKWISE,
    };
    if let Some(geo) = g.geometry(|s| unsafe {
        s.BeginFigure(top, D2D1_FIGURE_BEGIN_FILLED);
        s.AddArc(&D2D1_ARC_SEGMENT { point: bot, size: D2D_SIZE_F { width: r, height: r }, rotationAngle: 0.0, sweepDirection: limb, arcSize: D2D1_ARC_SIZE_SMALL });
        s.AddArc(&D2D1_ARC_SEGMENT { point: top, size: D2D_SIZE_F { width: rx.max(0.01), height: r }, rotationAngle: 0.0, sweepDirection: term, arcSize: D2D1_ARC_SIZE_SMALL });
        s.EndFigure(D2D1_FIGURE_END_CLOSED);
    }) {
        g.fill_geom(&geo, lit);
    }
}

/// Text whose changed characters roll vertically (numericText content transition).
#[allow(clippy::too_many_arguments)]
fn roll_text(a: &App, g: &Gfx, key: &'static str, s: &str, x: f32, y: f32, w: f32, h: f32, size: f32, weight: i32, align: Align, c: Rgba) {
    let (from, to, p) = a.roll(key, s);
    if p >= 1.0 || from == to || !a.anim_ok {
        return g.text(&to, x, y, w, h, size, weight, align, c);
    }
    let tc: Vec<char> = to.chars().collect();
    let fc: Vec<char> = from.chars().collect();
    let widths: Vec<f32> = tc.iter().map(|ch| g.measure(&ch.to_string(), size, weight)).collect();
    let total: f32 = widths.iter().sum();
    let mut cx = match align {
        Align::Left => x,
        Align::Center => x + (w - total) / 2.0,
        Align::Right => x + w - total,
    };
    let off = fc.len() as isize - tc.len() as isize; // align digits from the right
    let d = h * 0.38;
    for (i, ch) in tc.iter().enumerate() {
        let old = usize::try_from(i as isize + off).ok().and_then(|j| fc.get(j)).copied();
        let cw = widths[i];
        if old == Some(*ch) {
            g.text(&ch.to_string(), cx, y, cw + 4.0, h, size, weight, Align::Left, c);
        } else {
            if let Some(o) = old {
                faded(g, 1.0 - p, || g.text(&o.to_string(), cx, y - d * p, cw + 4.0, h, size, weight, Align::Left, c));
            }
            faded(g, p, || g.text(&ch.to_string(), cx, y + d * (1.0 - p), cw + 4.0, h, size, weight, Align::Left, c));
        }
        cx += cw;
    }
}

/// Whole-line swap: the old line drifts up and fades while the new one rises in.
#[allow(clippy::too_many_arguments)]
fn line_swap(a: &App, g: &Gfx, key: &'static str, s: &str, x: f32, y: f32, w: f32, h: f32, size: f32, weight: i32, c: Rgba) {
    let (from, to, p) = a.roll(key, s);
    if p >= 1.0 || from == to {
        return g.text(&to, x, y, w, h, size, weight, Align::Center, c);
    }
    let d = 10.0;
    faded(g, (1.0 - p) * (1.0 - p), || g.text(&from, x, y - d * p, w, h, size, weight, Align::Center, c));
    faded(g, p, || g.text(&to, x, y + d * (1.0 - p), w, h, size, weight, Align::Center, c));
}

/// Five-bar equaliser in the album accent colour, animated by the compositor (zero CPU here);
/// static while the live waveform is off, motion is reduced, or battery saver is on.
fn waveform(a: &App, g: &Gfx, x: f32, cy: f32, scale: f32) {
    if a.store.settings.live_waveform && a.anim_ok && !a.saver {
        g.bars_at.set(Some(([x, cy, 16.0 * scale, g.alpha.get()], a.accent)));
        return;
    }
    for (i, k) in [0.45, 0.9, 0.62, 1.0, 0.55].iter().enumerate() {
        let bh = (4.0 + 12.0 * k) * scale;
        g.fill_rrect(x + i as f32 * 6.0, cy - bh / 2.0, 3.2, bh, 1.6, a.accent);
    }
}

/// An indeterminate progress sweep (unknown total): a soft segment gliding along the track.
fn sweep(a: &App, g: &Gfx, x: f32, y: f32, w: f32, h: f32, c: Rgba) {
    g.fill_rrect(x, y, w, h, h / 2.0, with_alpha(c, 0.2));
    let seg = w * 0.32;
    let t = if a.anim_ok && !a.saver { (clock() * 0.7).fract() } else { 0.34 };
    let sx = x - seg + (w + seg) * t;
    let (l, r) = (sx.max(x), (sx + seg).min(x + w));
    if r > l {
        g.fill_rrect(l, y, r - l, h, h / 2.0, c);
    }
}

// ---------------- compact (collapsed) ----------------

fn compact(a: &App, g: &Gfx, x0: f32, w: f32, h: f32) {
    let cy = h / 2.0;
    let pop = a.pop.value;
    if let Some(p) = &a.peek {
        return peek(a, g, &p.kind, x0, w, h);
    }
    // Secondary activities live in the bubbles split off to the right (minimal presentation);
    // their content fades in as they detach and out as they merge back.
    let x1 = x0 + w;
    for i in 0..2 {
        let s = a.split[i].value;
        if let (true, Some(l)) = (s > 0.05, a.bubble_live[i]) {
            let (bx, by, br) = bubble(x1, h, i, s.min(1.0));
            faded(g, ((s - 0.5) / 0.5).clamp(0.0, 1.0), || chip(a, g, l, bx, by, br));
        }
    }
    privacy_dots(a, g, x0 + w, cy);
    if a.previewing() {
        return scaled(g, pop, x0 + w / 2.0, cy, || face::eyes(a, g, x0 + w / 2.0, cy));
    }
    let now = now_ms();
    match a.live().first() {
        Some(Live::Transfer) => return transfer_pill(a, g, x0, x1, h),
        Some(Live::Run) => {
            let r = &a.runs[0];
            scaled(g, pop, x0 + 24.0, cy, || g.icon(ic::PACKAGE, x0 + 24.0, cy, 14.0, CYAN));
            g.text(&r.label, x0 + 42.0, 0.0, 120.0, h, 12.5, SEMIBOLD, Align::Left, WHITE);
            sweep(a, g, x0 + 170.0, cy - 2.5, x1 - 64.0 - x0 - 170.0, 5.0, CYAN);
            g.text(&mmss(r.started.elapsed().as_millis() as i64), x1 - 58.0, 0.0, 44.0, h, 12.0, MEDIUM, Align::Right, DIM);
            return;
        }
        Some(Live::Download) => {
            let d = &a.dl.active[0];
            scaled(g, pop, x0 + 24.0, cy, || g.icon(ic::DOWNLOAD, x0 + 24.0, cy, 14.0, BLUE));
            g.text(&d.name, x0 + 42.0, 0.0, 118.0, h, 12.5, SEMIBOLD, Align::Left, WHITE);
            sweep(a, g, x0 + 166.0, cy - 2.5, x1 - 80.0 - x0 - 166.0, 5.0, BLUE);
            let right = if d.rate > 0.0 { crate::sysmon::rate(d.rate) } else { fmt_size(d.bytes) };
            g.text(&right, x1 - 74.0, 0.0, 60.0, h, 11.5, MEDIUM, Align::Right, DIM);
            return;
        }
        Some(Live::Timer) => {
            let t = std::time::Instant::now();
            ring_pill(a, g, x0, cy, a.timer.progress(t), YELLOW, a.timer.running(), pop);
            roll_text(a, g, "ctimer", &crate::store::hmmss(a.timer.left(t)), x1 - 96.0, 0.0, 76.0, h, 14.0, SEMIBOLD, Align::Right, YELLOW);
            return;
        }
        Some(Live::Focus) => {
            let col = if matches!(a.focus.phase, Phase::Short | Phase::Long) { GREEN } else { ORANGE };
            ring_pill(a, g, x0, cy, a.focus.progress(now), col, a.focus.running(), pop);
            roll_text(a, g, "cfocus", &mmss(a.focus.left(now)), x1 - 96.0, 0.0, 76.0, h, 14.0, SEMIBOLD, Align::Right, col);
            return;
        }
        Some(Live::Stopwatch) => {
            scaled(g, pop, x0 + 24.0, cy, || g.icon(ic::TIMER, x0 + 24.0, cy, 14.0, CYAN));
            let e = a.stopwatch.elapsed(std::time::Instant::now());
            g.text(&crate::store::stopwatch_text(e), x1 - 110.0, 0.0, 90.0, h, 14.0, SEMIBOLD, Align::Right, CYAN);
            return;
        }
        Some(Live::Meeting) => {
            if let Some(e) = a.meeting_now() {
                scaled(g, pop, x0 + 24.0, cy, || g.icon(ic::VIDEO, x0 + 24.0, cy, 14.0, GREEN));
                g.text(&e.title, x0 + 42.0, 0.0, x1 - x0 - 130.0, h, 12.5, SEMIBOLD, Align::Left, WHITE);
                g.text(&format!("{} min left", ((e.end - now) / 60_000).max(1)), x1 - 86.0, 0.0, 70.0, h, 11.5, MEDIUM, Align::Right, GREEN);
            }
            return;
        }
        Some(Live::Lyric) => {
            if let Some(line) = a.compact_lyric() {
                // Split notch: art | the sung line (rolls between lines) | waveform.
                let s = h - 12.0;
                art(a, g, x0 + 13.0, 6.0, s, 7.0, pop);
                let tx = x0 + 22.0 + s;
                line_swap(a, g, "clyric", line, tx, 0.0, x1 - 56.0 - tx, h, 13.5, SEMIBOLD, WHITE);
                waveform(a, g, x1 - 44.0, cy, 0.8);
            }
            return;
        }
        Some(Live::Media) => {
            let s = h - 10.0;
            art(a, g, x0 + 12.0, 5.0, s, 7.0, pop);
            waveform(a, g, x1 - 44.0, cy, 1.0);
            return;
        }
        Some(Live::Game) => {
            scaled(g, pop, x0 + 24.0, cy, || g.icon(ic::GAME, x0 + 24.0, cy, 15.0, GREEN));
            roll_text(a, g, "clock", &local_at(now).hhmm(), x1 - 70.0, 0.0, 54.0, h, 14.0, SEMIBOLD, Align::Right, WHITE);
            return;
        }
        None => {}
    }
    if a.rest > 0 || a.waving {
        return scaled(g, pop, x0 + w / 2.0, cy, || face::eyes(a, g, x0 + w / 2.0, cy));
    }
    // Idle: clock left, battery (or date on desktops) right. With the clock switched off,
    // only the battery stays (centred), or nothing: a plain notch.
    let (has, pct, ac) = a.battery;
    if a.store.settings.minimal {
        return; // the slim bezel bar: nothing written on it
    }
    if !a.store.settings.show_clock {
        if has {
            battery_icon(g, x0 + w / 2.0 + 8.0, cy, pct, ac);
            g.text(&format!("{pct}%"), x0 + w / 2.0 - 50.0, 0.0, 46.0, h, 12.5, MEDIUM, Align::Right, DIM);
        }
        return;
    }
    let t = local_at(now);
    roll_text(a, g, "clock", &t.hhmm(), x0 + 18.0, 0.0, 70.0, h, 14.0, SEMIBOLD, Align::Left, WHITE);
    let x1 = x0 + w;
    if has {
        battery_icon(g, x1 - 44.0, cy, pct, ac);
        g.text(&format!("{pct}%"), x1 - 96.0, 0.0, 46.0, h, 12.5, MEDIUM, Align::Right, DIM);
    } else {
        const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        g.text(&format!("{} {}", DAYS[t.dow as usize % 7], t.day), x1 - 96.0, 0.0, 78.0, h, 12.5, MEDIUM, Align::Right, DIM);
    }
}

/// Album art (or a note) at the left of the pill, popping in when it changes.
fn art(a: &App, g: &Gfx, x: f32, y: f32, s: f32, r: f32, pop: f32) {
    scaled(g, pop, x + s / 2.0, y + s / 2.0, || match &a.art {
        Some(img) => g.image(img, x, y, s, s, r, 1.0),
        None => g.icon(ic::MUSIC, x + s / 2.0, y + s / 2.0, 12.0, DIM),
    });
}

/// A progress ring with a breathing core (focus, timer) at the pill's left.
#[allow(clippy::too_many_arguments)]
fn ring_pill(a: &App, g: &Gfx, x0: f32, cy: f32, progress: f32, col: Rgba, running: bool, pop: f32) {
    let breath = if running && a.anim_ok && !a.saver { 0.55 + 0.45 * ((now_ms() % 4000) as f32 / 4000.0 * std::f32::consts::TAU).sin().abs() } else { 0.6 };
    let ix = x0 + 24.0;
    scaled(g, pop, ix, cy, || {
        g.stroke_circle(ix, cy, 8.5, 2.8, hex(0xFFFFFF, 0.16));
        g.arc(ix, cy, 8.5, 2.8, progress, with_alpha(col, breath.max(0.75)));
        g.circle(ix, cy, 2.6 * breath, with_alpha(col, breath));
    });
}

/// Live activity: a running transfer. Direction, who, a bar that glides between the ~10 Hz
/// updates, speed and time left.
fn transfer_pill(a: &App, g: &Gfx, x0: f32, x1: f32, h: f32) {
    let Some(x) = a.xfers.iter().max_by_key(|x| x.total) else { return };
    let cy = h / 2.0;
    let ix = x0 + 26.0;
    let lvl = a.level.value.clamp(0.0, 1.0);
    scaled(g, a.pop.value, ix, cy, || g.icon(if x.out { ic::UPLOAD } else { ic::DOWNLOAD }, ix, cy, 14.0, BLUE));
    let name: String = x.peer.chars().take(18).collect();
    let nw = g.measure(&name, 12.5, SEMIBOLD).min(96.0);
    g.text(&name, x0 + 44.0, 0.0, nw + 2.0, h, 12.5, SEMIBOLD, Align::Left, WHITE);
    let (rate, left) = a.transfer_rate();
    let mut right = [rate, left].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
    let more = a.xfers.len() - 1;
    if more > 0 {
        right = format!("{right}  +{more}");
    }
    let rw = g.measure(&right, 11.5, MEDIUM).max(30.0) + 4.0;
    let bx = x0 + 52.0 + nw;
    let bw = (x1 - 18.0 - rw - 8.0 - bx).max(30.0);
    g.fill_rrect(bx, cy - 3.0, bw, 6.0, 3.0, with_alpha(BLUE, 0.22));
    g.fill_rrect(bx, cy - 3.0, (bw * lvl).max(6.0), 6.0, 3.0, BLUE);
    g.text(&right, x1 - 18.0 - rw, 0.0, rw, h, 11.5, MEDIUM, Align::Right, DIM);
}

/// A secondary activity inside its bubble (radius `r`): a thin progress ring where it has one,
/// and its glyph in the activity colour. No filled disc: the bubble is the container.
fn chip(a: &App, g: &Gfx, l: Live, cx: f32, cy: f32, r: f32) {
    let now = std::time::Instant::now();
    let ring_r = r - 3.5;
    let (icon, col, ring) = match l {
        Live::Transfer => (ic::TRANSFER, BLUE, Some(a.level.value.clamp(0.0, 1.0))),
        Live::Run => (ic::PACKAGE, CYAN, None),
        Live::Download => (ic::DOWNLOAD, BLUE, None),
        Live::Timer => (ic::TIMER, YELLOW, Some(a.timer.progress(now))),
        Live::Focus => (ic::TIMER, if matches!(a.focus.phase, Phase::Short | Phase::Long) { GREEN } else { ORANGE }, Some(a.focus.progress(now_ms()))),
        // One lap of the ring per minute, like a second hand.
        Live::Stopwatch => (ic::TIMER, CYAN, Some((a.stopwatch.elapsed(now) % 60_000) as f32 / 60_000.0)),
        Live::Meeting => (ic::VIDEO, GREEN, None),
        Live::Lyric | Live::Media => {
            let s = (r - 2.5) * 2.0;
            match &a.art {
                Some(img) => g.image(img, cx - s / 2.0, cy - s / 2.0, s, s, s / 2.0, 1.0),
                None => g.icon(ic::MUSIC, cx, cy, 11.0, DIM),
            }
            return;
        }
        Live::Game => (ic::GAME, GREEN, None),
    };
    if let Some(p) = ring {
        g.stroke_circle(cx, cy, ring_r, 2.0, hex(0xFFFFFF, 0.14));
        g.arc(cx, cy, ring_r, 2.0, p, col);
    }
    g.icon(icon, cx, cy, 10.0, col);
}

fn peek(a: &App, g: &Gfx, k: &PeekKind, x0: f32, w: f32, h: f32) {
    let x1 = x0 + w;
    let cy = h / 2.0;
    let ix = x0 + 26.0;
    let pop = a.pop.value;
    if let PeekKind::Power { charging: true, .. } = k {
        // Charging: bolt pops in, a green fill sweeps up to the battery level.
        let lvl = a.level.value.clamp(0.0, 1.0);
        scaled(g, pop, ix, cy, || g.icon(ic::BOLT, ix, cy, 15.0, GREEN));
        let (bx, bw) = (x0 + 50.0, w - 50.0 - 60.0);
        g.fill_rrect(bx, cy - 4.0, bw, 8.0, 4.0, with_alpha(GREEN, 0.18));
        g.fill_rrect(bx, cy - 4.0, (bw * lvl).max(8.0), 8.0, 4.0, GREEN);
        g.text(&format!("{}%", (lvl * 100.0).round()), x1 - 58.0, 0.0, 40.0, h, 13.5, SEMIBOLD, Align::Right, GREEN);
        return;
    }
    if matches!(k, PeekKind::Volume | PeekKind::Brightness) {
        let lvl = a.level.value.clamp(0.0, 1.0);
        let icon = match k {
            PeekKind::Volume => volume_icon(lvl, a.muted),
            _ => brightness_icon(lvl),
        };
        scaled(g, pop, ix, cy, || g.icon(icon, ix, cy, 15.0, WHITE));
        let (bx, bw) = (x0 + 50.0, w - 50.0 - 60.0);
        g.fill_rrect(bx, cy - 3.5, bw, 7.0, 3.5, hex(0xFFFFFF, 0.18));
        g.fill_rrect(bx, cy - 3.5, (bw * lvl).max(7.0), 7.0, 3.5, WHITE);
        g.text(&format!("{}", (lvl * 100.0).round()), x1 - 54.0, 0.0, 34.0, h, 13.5, SEMIBOLD, Align::Right, DIM);
        return;
    }
    if let PeekKind::Shot(p) = k {
        // Screenshot: its thumbnail, so you see what was captured.
        match a.thumbs.get(&path_key(p)) {
            Some(img) => scaled(g, pop, x0 + 40.0, cy, || g.image(img, x0 + 16.0, cy - 20.0, 48.0, 40.0, 8.0, 1.0)),
            None => g.icon(ic::IMAGE, x0 + 40.0, cy, 18.0, WHITE),
        }
        g.text("Screenshot saved", x0 + 76.0, cy - 19.0, w - 96.0, 20.0, 14.0, SEMIBOLD, Align::Left, WHITE);
        g.text(file_name(p), x0 + 76.0, cy, w - 96.0, 18.0, 12.0, MEDIUM, Align::Left, DIM);
        return;
    }
    // Alerts (notifications, reminders, events, focus): the taller two-line presentation,
    // an icon tile concentric with the capsule (radius = h/2 − inset).
    if let Some((title, line)) = alert_lines(a, k) {
        let inset = 12.0;
        let tr = cy - inset;
        let tx = x0 + inset + tr;
        let col = match k {
            PeekKind::Event(..) => BLUE,
            PeekKind::Note(_) => WHITE,
            _ => ORANGE,
        };
        scaled(g, pop, tx, cy, || match k {
            PeekKind::Note(id) if a.note_icons.contains_key(id) => {
                g.circle(tx, cy, tr, hex(0xFFFFFF, 0.1));
                if let Some(img) = a.note_icons.get(id) {
                    g.image(img, tx - tr * 0.62, cy - tr * 0.62, tr * 1.24, tr * 1.24, 6.0, 1.0);
                }
            }
            _ => {
                g.circle(tx, cy, tr, with_alpha(col, 0.18));
                let glyph = match k {
                    PeekKind::Event(..) => ic::CALENDAR,
                    PeekKind::Focus(_) => ic::TIMER,
                    _ => ic::BELL,
                };
                g.icon(glyph, tx, cy, 15.0, if col == WHITE { WHITE } else { col });
            }
        });
        let lx = tx + tr + 12.0;
        let lw = x1 - lx - 22.0;
        g.text(&title, lx, cy - 20.0, lw, 21.0, 14.5, SEMIBOLD, Align::Left, WHITE);
        g.text(&line, lx, cy + 1.0, lw, 19.0, 12.5, MEDIUM, Align::Left, if col == WHITE { DIM } else { col });
        return;
    }
    let (main, sub) = peek_text(a, k);
    scaled(g, pop, ix, cy, || match k {
        PeekKind::Caps(_) => g.icon(ic::KEYBOARD, ix, cy, 16.0, WHITE),
        PeekKind::Lang(..) => g.icon(ic::KEYBOARD, ix, cy, 16.0, WHITE),
        PeekKind::Power { charging, pct } => battery_icon(g, ix - 13.0, cy, *pct, *charging),
        PeekKind::LowBattery(p) => battery_icon(g, ix - 13.0, cy, *p, false),
        PeekKind::Net { online, .. } => {
            g.icon(ic::WIFI, ix, cy, 16.0, if *online { WHITE } else { DIM });
            if !online {
                g.line(ix - 8.0, cy - 8.0, ix + 8.0, cy + 8.0, 1.8, RED);
            }
        }
        PeekKind::Output(n) => {
            let l = n.to_lowercase();
            let head = ["head", "airpod", "bud", "earphone", "hands-free", "wh-", "wf-", "beats"].iter().any(|s| l.contains(s));
            g.icon(if head { ic::HEADPHONES } else { ic::SPEAKER }, ix, cy, 16.0, WHITE);
        }
        PeekKind::Reminder(_) => g.icon(ic::BELL, ix, cy, 16.0, ORANGE),
        PeekKind::Focus(_) => g.icon(ic::TIMER, ix, cy, 16.0, ORANGE),
        PeekKind::Track => match &a.art {
            Some(img) => g.image(img, ix - 12.0, cy - 12.0, 24.0, 24.0, 6.0, 1.0),
            None => g.icon(ic::MUSIC, ix, cy, 14.0, WHITE),
        },
        PeekKind::Note(id) => match a.note_icons.get(id) {
            Some(img) => g.image(img, ix - 13.0, cy - 13.0, 26.0, 26.0, 7.0, 1.0),
            None => g.icon(ic::BELL, ix, cy, 16.0, WHITE),
        },
        PeekKind::Privacy { cam, .. } => g.icon(if *cam { ic::CAMERA } else { ic::MIC }, ix, cy, 16.0, if *cam { GREEN } else { ORANGE }),
        PeekKind::Phone(..) | PeekKind::Code(..) => g.icon(ic::PHONE, ix, cy, 16.0, BLUE),
        PeekKind::Event(..) => g.icon(ic::CALENDAR, ix, cy, 15.0, BLUE),
        PeekKind::Converted(_, ok) => g.icon(ic::FOLDER, ix, cy, 15.0, if *ok { GREEN } else { DIM }),
        PeekKind::Copied(_, found) => g.icon(ic::COPY, ix, cy, 15.0, if *found { GREEN } else { DIM }),
        PeekKind::Status(icon, tone, ..) => g.icon(*icon, ix, cy, 15.0, tone_color(*tone)),
        PeekKind::Volume | PeekKind::Brightness | PeekKind::Shot(_) => {}
    });
    let sub_c = match k {
        PeekKind::Caps(true) | PeekKind::Power { charging: true, .. } => GREEN,
        PeekKind::LowBattery(_) => RED,
        PeekKind::Reminder(_) => ORANGE,
        PeekKind::Code(..) => BLUE,
        PeekKind::Status(_, t, ..) => if *t == Tone::Info { DIM } else { tone_color(*t) },
        _ => DIM,
    };
    let sub_w = if sub.is_empty() { 0.0 } else { g.measure(&sub, 12.5, MEDIUM).min(w * 0.4) + 6.0 };
    let tx = x0 + 50.0;
    g.text(&main, tx, 0.0, x1 - 20.0 - sub_w - tx, h, 14.0, SEMIBOLD, Align::Left, WHITE);
    if !sub.is_empty() {
        g.text(&sub, x1 - 20.0 - sub_w, 0.0, sub_w, h, 12.5, MEDIUM, Align::Right, sub_c);
    }
}

fn tone_color(t: Tone) -> Rgba {
    match t {
        Tone::Good => GREEN,
        Tone::Bad => RED,
        Tone::Info => BLUE,
    }
}

/// iOS-style privacy dots at the right edge of the compact pill.
fn privacy_dots(a: &App, g: &Gfx, x1: f32, cy: f32) {
    if !a.store.settings.privacy_dots {
        return;
    }
    let mut y = cy - if a.privacy.cam.is_some() && a.privacy.mic.is_some() { 4.5 } else { 0.0 };
    if a.privacy.cam.is_some() {
        g.circle(x1 - 9.0, y, 3.2, GREEN);
        y += 9.0;
    }
    if a.privacy.mic.is_some() {
        g.circle(x1 - 9.0, y, 3.2, ORANGE);
    }
}

// ---------------- expanded: components ----------------

struct Ui<'a> {
    a: &'a App,
    g: &'a Gfx,
    hits: &'a mut Vec<([f32; 4], Act)>,
    live: bool,
    /// Visible part of a scrolling list: hits outside it don't count.
    clip: Option<[f32; 4]>,
    /// A tooltip to draw on top of everything: (text, centre x, top y).
    tip: Option<(String, f32, f32, f32)>,
    /// The list about to be drawn: (offset, max) for its edge fades, and whether its clip
    /// pushed a fade layer.
    fade: std::cell::Cell<Option<(f32, f32)>>,
    layered: bool,
    /// The page's rectangle: tooltips stay inside it.
    bounds: [f32; 4],
}

/// Button styles.
#[derive(Clone, Copy, PartialEq)]
enum Style {
    Plain,
    Primary,
    Danger,
}

impl Ui<'_> {
    fn hit(&mut self, r: [f32; 4], act: Act) {
        if !self.live {
            return;
        }
        let r = match self.clip {
            Some([cx, cy, cw, ch]) => {
                let (x0, y0) = (r[0].max(cx), r[1].max(cy));
                let (x1, y1) = ((r[0] + r[2]).min(cx + cw), (r[1] + r[3]).min(cy + ch));
                if x1 <= x0 || y1 <= y0 {
                    return;
                }
                [x0, y0, x1 - x0, y1 - y0]
            }
            None => r,
        };
        self.hits.push((r, act));
    }

    /// Hover/press feedback amount (springs, so it fades rather than flips).
    fn fb(&self, act: Act) -> (f32, f32) {
        (self.a.hov(act), self.a.prs(act))
    }

    /// Clip drawing and hits to a rect (a scrolling list's viewport). A list that just asked
    /// for its offset (`scroll`) dissolves at an edge with more beyond it (opacity mask).
    fn push_clip(&mut self, r: [f32; 4]) {
        self.g.clip(r[0], r[1], r[2], r[3]);
        self.clip = Some(r);
        self.layered = false;
        if let Some((off, max)) = self.fade.take() {
            let f = 22.0;
            let top = (off / f).clamp(0.0, 1.0);
            let bottom = ((max - off) / f).clamp(0.0, 1.0);
            if top + bottom > 0.01 {
                self.layered = self.g.push_fade(r[0], r[1], r[2], r[3], f, top, bottom);
            }
        }
    }

    fn pop_clip(&mut self) {
        if std::mem::take(&mut self.layered) {
            self.g.pop_layer();
        }
        self.g.unclip();
        self.clip = None;
    }

    /// A list's scroll offset; records how far it can go (for the wheel). Past an end it
    /// rubber-bands (up to 40 DIP) and springs back.
    fn scroll(&self, p: Page, view_h: f32, content_h: f32) -> f32 {
        let max = (content_h - view_h).max(0.0);
        self.a.scroll_max.borrow_mut().insert(p, max);
        let off = self.a.scroll(p).clamp(-40.0, max + 40.0);
        self.fade.set(Some((off, max)));
        off
    }

    /// Thin scroll indicator at the right edge of a list.
    fn scrollbar(&self, x: f32, y: f32, h: f32, offset: f32, content: f32) {
        if content <= h + 1.0 {
            return;
        }
        let th = (h * h / content).max(18.0);
        let ty = y + (h - th) * (offset / (content - h)).clamp(0.0, 1.0);
        self.g.fill_rrect(x, ty, 3.0, th, 1.5, hex(0xFFFFFF, 0.22));
    }

    /// Round icon button: soft hover disc, sinks on press, pops on release.
    fn round_button(&mut self, cx: f32, cy: f32, r: f32, act: Act, draw: impl FnOnce(&Gfx)) {
        let (h, p) = self.fb(act);
        let g = self.g;
        if h + p.max(0.0) > 0.001 {
            g.circle(cx, cy, r, hex(0xFFFFFF, 0.1 * h + 0.08 * p.max(0.0)));
        }
        // Instant feedback: a slight lift on hover (≈1.04), a press sink, a bouncy release.
        scaled(g, 1.0 + 0.04 * h - 0.14 * p, cx, cy, || draw(g));
        self.hit([cx - r, cy - r, r * 2.0, r * 2.0], act);
    }

    /// An icon button with a tooltip.
    fn icon_button(&mut self, cx: f32, cy: f32, glyph: char, act: Act, active: bool, tip: &str) {
        let hv = self.a.hov(act);
        let c = if active { WHITE } else { mix(DIM, WHITE, hv) };
        if active {
            self.g.circle(cx, cy, 15.0, hex(0xFFFFFF, 0.16));
        }
        self.round_button(cx, cy, 15.0, act, |g| g.icon(glyph, cx, cy, 14.0, c));
        // Tooltips after a short dwell (the hover spring ≈150 ms), not while passing over.
        if hv > 0.97 && !tip.is_empty() {
            self.tip = Some((tip.to_string(), cx, cy - 15.0, cy + 15.0));
        }
    }

    /// The hovered control's tooltip, below it, or above it when there's no room below; always
    /// fully inside the notch (horizontally clamped to the page with a margin).
    fn draw_tip(&mut self) {
        let Some((t, cx, top, bottom)) = self.tip.take() else { return };
        let g = self.g;
        let [l, _, pw, ph] = self.bounds;
        let w = (g.measure(&t, 11.5, MEDIUM) + 20.0).min(pw - 24.0);
        let x = (cx - w / 2.0).clamp(l + 12.0, l + pw - 12.0 - w);
        let y = if bottom + 4.0 + 24.0 <= ph - 8.0 { bottom + 4.0 } else { (top - 28.0).max(4.0) };
        g.fill_rrect(x, y, w, 24.0, 12.0, theme::POPOVER);
        g.text(&t, x + 8.0, y, w - 16.0, 24.0, 11.5, MEDIUM, Align::Center, WHITE);
    }

    /// The standard action button (26 tall, pill). Destructive actions read "Confirm" once armed.
    /// Returns its width.
    fn button(&mut self, x: f32, y: f32, label: &str, icon: Option<char>, act: Act, style: Style) -> f32 {
        let g = self.g;
        let armed = self.a.confirm == Some(act);
        let label = if armed { "Confirm" } else { label };
        let (hv, pr) = self.fb(act);
        let tw = g.measure(label, 12.0, SEMIBOLD);
        let w = tw + if icon.is_some() { 42.0 } else { 24.0 };
        let h = 26.0;
        let (fill, ink) = match (style, armed) {
            (_, true) => (RED, WHITE),
            (Style::Primary, _) => (BLUE, WHITE),
            (Style::Danger, _) => (hex(0xFF453A, 0.14 + 0.08 * hv), mix(RED, WHITE, 0.15)),
            (Style::Plain, _) => (hex(0xFFFFFF, 0.08 + theme_hover(hv)), mix(hex(0xFFFFFF, 0.82), WHITE, hv)),
        };
        scaled(g, 1.0 - 0.06 * pr, x + w / 2.0, y + h / 2.0, || {
            g.fill_rrect(x, y, w, h, h / 2.0, fill);
            if style == Style::Primary && hv > 0.01 && !armed {
                g.fill_rrect(x, y, w, h, h / 2.0, hex(0xFFFFFF, 0.12 * hv));
            }
            let mut tx = x + 12.0;
            if let Some(i) = icon {
                g.icon(i, x + 19.0, y + h / 2.0, 12.0, ink);
                tx += 18.0;
            }
            g.text(label, tx, y, tw + 4.0, h, 12.0, SEMIBOLD, Align::Left, ink);
        });
        self.hit([x, y - 3.0, w, h + 6.0], act);
        w
    }

    /// Buttons laid out leftwards from `right`. Returns the x where they start.
    fn buttons_right(&mut self, right: f32, y: f32, items: &[(&str, Option<char>, Act, Style)]) -> f32 {
        let mut x = right;
        for (label, icon, act, style) in items.iter().rev() {
            let armed = self.a.confirm == Some(*act);
            let l = if armed { "Confirm" } else { label };
            let w = self.g.measure(l, 12.0, SEMIBOLD) + if icon.is_some() { 42.0 } else { 24.0 };
            x -= w;
            self.button(x, y, label, *icon, *act, *style);
            x -= 6.0;
        }
        x
    }

    /// The standard page title row: title, a quiet detail after it.
    fn title(&self, x: f32, title: &str, detail: &str) {
        let g = self.g;
        g.text(title, x, TOP - 8.0, 300.0, 26.0, theme::T_TITLE, SEMIBOLD, Align::Left, WHITE);
        if !detail.is_empty() {
            let tw = g.measure(title, theme::T_TITLE, SEMIBOLD);
            g.text(detail, x + tw + 8.0, TOP - 8.0, 260.0, 26.0, theme::T_SMALL, MEDIUM, Align::Left, FAINT);
        }
    }

    /// Segmented control (iOS): returns its width.
    fn segmented(&mut self, x: f32, y: f32, items: &[(&str, Act)], current: usize) -> f32 {
        let g = self.g;
        let widths: Vec<f32> = items.iter().map(|(l, _)| g.measure(l, 12.0, SEMIBOLD) + 22.0).collect();
        let total: f32 = widths.iter().sum::<f32>() + 4.0;
        g.fill_rrect(x, y, total, 28.0, 14.0, CARD);
        let mut cx = x + 2.0;
        for (i, ((label, act), w)) in items.iter().zip(&widths).enumerate() {
            let on = i == current;
            let hv = self.a.hov(*act);
            if on {
                g.fill_rrect(cx, y + 2.0, *w, 24.0, 12.0, hex(0xFFFFFF, 0.2));
            } else if hv > 0.01 {
                g.fill_rrect(cx, y + 2.0, *w, 24.0, 12.0, hex(0xFFFFFF, 0.06 * hv));
            }
            g.text(label, cx, y, *w, 28.0, 12.0, SEMIBOLD, Align::Center, if on { WHITE } else { mix(DIM, WHITE, hv) });
            self.hit([cx, y, *w, 28.0], *act);
            cx += w;
        }
        total
    }

    /// One-line text input bound to a field (draft kept while elsewhere).
    #[allow(clippy::too_many_arguments)]
    fn field(&mut self, r: [f32; 4], f: Field, placeholder: &str, icon: char, act: Act, accent: Rgba, secret: bool) {
        let (a, g) = (self.a, self.g);
        let [fx, fy, fw, fh] = r;
        let focused = a.field == f && a.edit.focused;
        let hv = a.hov(act);
        g.fill_rrect(fx, fy, fw, fh, theme::R_CTRL + 1.0, hex(0xFFFFFF, if focused { 0.13 } else { 0.08 + 0.04 * hv }));
        if focused {
            g.stroke_rrect(fx, fy, fw, fh, theme::R_CTRL + 1.0, 1.3, with_alpha(accent, 0.85));
        }
        g.icon(icon, fx + 18.0, fy + fh / 2.0, 12.0, DIM);
        let tx = fx + 36.0;
        let avail = fw - 46.0;
        let (text, cursor, sel) = if a.field == f { (a.edit.string(), a.edit.cursor, a.edit.selection()) } else { (a.text_of(f), 0, None) };
        let shown = if secret { "\u{2022}".repeat(text.chars().count()) } else { text.clone() };
        if shown.is_empty() {
            g.text(placeholder, tx, fy, avail, fh, 13.5, MEDIUM, Align::Left, FAINT);
            if focused {
                g.fill_rect(tx, fy + 10.0, 1.8, fh - 20.0, accent);
            }
        } else {
            let chars: Vec<char> = shown.chars().collect();
            let upto = |i: usize| -> String { chars[..i.min(chars.len())].iter().collect() };
            let caret = if focused { g.measure(&upto(cursor), 13.5, MEDIUM) } else { 0.0 };
            let shift = (caret - avail + 8.0).max(0.0);
            g.clip(tx, fy, avail, fh);
            if let (true, Some((s0, s1))) = (focused, sel) {
                let x0 = g.measure(&upto(s0), 13.5, MEDIUM);
                let x1 = g.measure(&upto(s1), 13.5, MEDIUM);
                g.fill_rrect(tx - shift + x0, fy + 8.0, (x1 - x0).max(2.0), fh - 16.0, 4.0, hex(0x0A84FF, 0.45));
            }
            g.text(&shown, tx - shift, fy, avail + shift + 400.0, fh, 13.5, MEDIUM, Align::Left, WHITE);
            if focused {
                g.fill_rect(tx - shift + caret, fy + 9.0, 1.8, fh - 18.0, accent);
            }
            g.unclip();
        }
        self.hit(r, act);
    }

    /// Empty / unavailable state: icon, a line, a quieter line, optional action. Centred.
    #[allow(clippy::too_many_arguments)]
    fn empty(&mut self, x: f32, y: f32, w: f32, h: f32, icon: char, title: &str, sub: &str, action: Option<(&str, Act)>) {
        let g = self.g;
        let block = 22.0 + 24.0 + if sub.is_empty() { 0.0 } else { 20.0 } + if action.is_some() { 40.0 } else { 0.0 };
        let mut cy = y + (h - block) / 2.0;
        g.icon(icon, x + w / 2.0, cy + 10.0, 20.0, FAINT);
        cy += 26.0;
        g.text(title, x, cy, w, 22.0, 14.0, SEMIBOLD, Align::Center, DIM);
        cy += 22.0;
        if !sub.is_empty() {
            g.text(sub, x + 20.0, cy, w - 40.0, 20.0, 12.0, MEDIUM, Align::Center, FAINT);
            cy += 22.0;
        }
        if let Some((label, act)) = action {
            let bw = g.measure(label, 12.0, SEMIBOLD) + 24.0;
            self.button(x + (w - bw) / 2.0, cy + 6.0, label, None, act, Style::Primary);
        }
    }

    /// A list row: rounded, hover-highlighted. Returns hover amount.
    fn row_bg(&mut self, r: [f32; 4], act: Option<Act>, selected: bool) -> f32 {
        let hv = act.map_or(0.0, |a| self.a.hov(a));
        let fill = if selected { 0.14 } else { 0.05 + theme_hover(hv) };
        self.g.fill_rrect(r[0], r[1], r[2], r[3], 12.0, hex(0xFFFFFF, fill));
        if let Some(a) = act {
            self.hit(r, a);
        }
        hv
    }

    /// A small square icon button inside a row (hover reveals it more).
    fn mini(&mut self, cx: f32, cy: f32, glyph: char, act: Act, c: Rgba, tip: &str) {
        let (hv, pr) = self.fb(act);
        let armed = self.a.confirm == Some(act);
        let g = self.g;
        scaled(g, 1.0 + 0.04 * hv - 0.12 * pr, cx, cy, || {
            g.fill_rrect(cx - 13.0, cy - 13.0, 26.0, 26.0, 9.0, if armed { RED } else { hex(0xFFFFFF, 0.06 + 0.1 * hv) });
            g.icon(glyph, cx, cy, 11.5, if armed { WHITE } else { mix(c, WHITE, hv) });
        });
        self.hit([cx - 14.0, cy - 14.0, 28.0, 28.0], act);
        if armed {
            self.tip = Some(("Click again to confirm".into(), cx, cy - 13.0, cy + 13.0));
        } else if hv > 0.97 && !tip.is_empty() {
            self.tip = Some((tip.to_string(), cx, cy - 13.0, cy + 13.0));
        }
    }

    /// Determinate progress bar.
    fn bar(&self, x: f32, y: f32, w: f32, frac: f32, c: Rgba) {
        self.g.fill_rrect(x, y, w, 4.0, 2.0, hex(0xFFFFFF, 0.14));
        self.g.fill_rrect(x, y, (w * frac.clamp(0.0, 1.0)).max(4.0), 4.0, 2.0, c);
    }

    /// Sparkline of recent values (0..1), newest at the right, with a soft fill.
    fn spark(&self, x: f32, y: f32, w: f32, h: f32, vals: &[f32], c: Rgba) {
        if vals.len() < 2 {
            return;
        }
        let g = self.g;
        let n = 60.max(vals.len());
        let step = w / (n - 1) as f32;
        let x_of = |i: usize| x + w - (vals.len() - 1 - i) as f32 * step;
        let y_of = |v: f32| y + h - v.clamp(0.0, 1.0) * h;
        if let Some(fill) = g.geometry(|s| unsafe {
            s.BeginFigure(v2(x_of(0), y + h), D2D1_FIGURE_BEGIN_FILLED);
            for (i, v) in vals.iter().enumerate() {
                s.AddLine(v2(x_of(i), y_of(*v)));
            }
            s.AddLine(v2(x + w, y + h));
            s.EndFigure(D2D1_FIGURE_END_CLOSED);
        }) {
            g.fill_geom(&fill, with_alpha(c, 0.16));
        }
        if let Some(line) = g.geometry(|s| unsafe {
            s.BeginFigure(v2(x_of(0), y_of(vals[0])), D2D1_FIGURE_BEGIN_HOLLOW);
            for (i, v) in vals.iter().enumerate().skip(1) {
                s.AddLine(v2(x_of(i), y_of(*v)));
            }
            s.EndFigure(D2D1_FIGURE_END_OPEN);
        }) {
            g.stroke_geom(&line, 1.6, c);
        }
    }

    fn pill(&mut self, r: [f32; 4], label: &str, act: Act, fill: Rgba, text: Rgba) {
        let (h, p) = self.fb(act);
        let g = self.g;
        let (cx, cy) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        scaled(g, 1.0 - 0.06 * p, cx, cy, || {
            g.fill_rrect(r[0], r[1], r[2], r[3], r[3] / 2.0, fill);
            if h > 0.001 {
                g.fill_rrect(r[0], r[1], r[2], r[3], r[3] / 2.0, hex(0xFFFFFF, 0.12 * h));
            }
            g.text(label, r[0], r[1], r[2], r[3], 14.0, SEMIBOLD, Align::Center, text);
        });
        self.hit(r, act);
    }

    fn text_button(&mut self, r: [f32; 4], label: &str, act: Act) {
        let (h, _) = self.fb(act);
        self.g.text(label, r[0], r[1], r[2], r[3], 12.5, MEDIUM, Align::Center, mix(FAINT, WHITE, h));
        self.hit(r, act);
    }

    // ---------------- header ----------------

    fn header(&mut self, l: f32, w: f32) {
        let (a, g) = (self.a, self.g);
        let x0 = l + PAD - 4.0;
        let tabs = a.pages();
        // Matched-geometry highlight: slides with a bouncy spring and stretches with speed.
        let stretch = (a.tab_x.vel.abs() * 0.022).min(18.0);
        let module_page = !a.page.transient() && !matches!(a.page, Page::Panel | Page::Notifications | Page::Share);
        if module_page {
            g.fill_rrect(x0 + a.tab_x.value - stretch / 2.0, 12.0, 38.0 + stretch, 32.0, 12.0, hex(0xFFFFFF, 0.15));
        }
        for (i, p) in tabs.iter().enumerate() {
            let act = Act::Tab(*p);
            let x = x0 + i as f32 * TAB_STRIDE;
            let active = a.page == *p;
            let (hv, pr) = self.fb(act);
            if !active && hv > 0.001 {
                g.fill_rrect(x, 12.0, 38.0, 32.0, 12.0, hex(0xFFFFFF, 0.07 * hv));
            }
            let c = if active { WHITE } else { mix(DIM, WHITE, hv * 0.6) };
            let (cx, cy) = (x + 19.0, 28.0);
            scaled(g, 1.0 + 0.04 * hv - 0.1 * pr, cx, cy, || g.icon(theme::page_icon(*p), cx, cy, 15.0, c));
            self.hit([x, 12.0, 38.0, 32.0], act);
            if hv > 0.97 {
                self.tip = Some((p.label().into(), cx, 12.0, 44.0));
            }
        }
        // More: every module. Showing a module that isn't a tab, it wears that module's icon.
        let mx = x0 + tabs.len() as f32 * TAB_STRIDE;
        let act = Act::Tab(Page::More);
        let (hv, pr) = self.fb(act);
        let off_tab = module_page && !tabs.contains(&a.page);
        if !off_tab && hv > 0.001 {
            g.fill_rrect(mx, 12.0, 38.0, 32.0, 12.0, hex(0xFFFFFF, 0.07 * hv));
        }
        let glyph = if off_tab && a.page != Page::More { theme::page_icon(a.page) } else { ic::MORE };
        let c = if off_tab { WHITE } else { mix(DIM, WHITE, hv * 0.6) };
        scaled(g, 1.0 + 0.04 * hv - 0.1 * pr, mx + 19.0, 28.0, || g.icon(glyph, mx + 19.0, 28.0, 15.0, c));
        self.hit([mx, 12.0, 38.0, 32.0], act);
        if hv > 0.97 {
            self.tip = Some((if off_tab { a.page.label() } else { "All modules" }.into(), mx + 19.0, 12.0, 44.0));
        }

        // Status and window actions share the same alignment on every page.
        let r = l + w - PAD;
        roll_text(a, g, "hclock", &local_at(now_ms()).hhmm(), r - 44.0, 12.0, 44.0, 32.0, 14.0, SEMIBOLD, Align::Right, DIM);
        let (has, pct, ac) = a.battery;
        let mut gx = r - 66.0;
        if has {
            let bx = r - 44.0 - 8.0 - 27.0;
            battery_icon(g, bx, 28.0, pct, ac);
            g.text(&format!("{pct}%"), bx - 40.0, 12.0, 36.0, 32.0, 12.5, MEDIUM, Align::Right, DIM);
            gx = bx - 40.0 - 20.0;
        }
        let unread = a.visible_notes().count();
        let items = [
            (ic::SETTINGS, Act::OpenSettings, false, "Settings"),
            (ic::BELL, Act::Tab(Page::Notifications), a.page == Page::Notifications, "Notifications"),
            (ic::SLIDERS, Act::Panel, a.page == Page::Panel, "Control center"),
            (ic::SHARE, Act::Tab(Page::Share), matches!(a.page, Page::Share | Page::Incoming | Page::SendTo | Page::Pair), "Share"),
        ];
        for (i, (glyph, act, on, tip)) in items.into_iter().enumerate() {
            let cx = gx - i as f32 * 32.0;
            self.icon_button(cx, 28.0, glyph, act, on, tip);
            if glyph == ic::BELL && unread > 0 && !on {
                g.circle(cx + 7.0, 21.0, 3.4, BLUE);
            }
            if glyph == ic::SHARE && !a.xfers.is_empty() && !on {
                g.circle(cx + 7.0, 21.0, 3.4, BLUE);
            }
        }
    }

    fn page(&mut self, p: Page, l: f32, w: f32, h: f32) {
        match p {
            Page::Media => self.media(l, w, h),
            Page::Calendar => self.calendar(l, w),
            Page::Shelf => self.shelf(l, w, h),
            Page::Clipboard => self.clipboard(l, w, h),
            Page::Focus => self.focus(l, w),
            Page::Todo => self.todo(l, w),
            Page::Launcher => self.launcher(l, w, h),
            Page::Panel => self.panel(l, w),
            Page::Notifications => self.notifications(l, w, h),
            Page::Share => self.share(l, w, h),
            Page::Monitor => self.monitor(l, w),
            Page::Downloads => self.downloads(l, w, h),
            Page::Screenshots => self.screenshots(l, w, h),
            Page::Meetings => self.meetings(l, w),
            Page::Notes => self.notes(l, w, h),
            Page::Developer => self.developer(l, w, h),
            Page::Workspaces => self.workspaces(l, w, h),
            Page::Ask => self.ask(l, w, h),
            Page::Gaming => self.gaming(l, w),
            Page::Packages => self.packages(l, w, h),
            Page::Integrations => self.integrations(l, w, h),
            Page::Widgets => self.widgets(l, w),
            Page::More => self.more(l, w, h),
            Page::Incoming => self.incoming(l, w),
            Page::Pair => self.pair(l, w, h),
            Page::SendTo => self.send_to(l, w, h),
        }
    }
}

/// Hover fill on top of a resting fill.
fn theme_hover(hv: f32) -> f32 {
    0.07 * hv
}

#[cfg(test)]
mod tests {
    #[test]
    fn ago_reads_naturally() {
        let now = 10_000_000_000;
        assert_eq!(super::ago(now - 20_000, now), "just now");
        assert_eq!(super::ago(now - 5 * 60_000, now), "5 min ago");
        assert_eq!(super::ago(now - 3 * 3_600_000, now), "3 h ago");
        assert_eq!(super::ago(now - 2 * 86_400_000, now), "2 d ago");
    }

    #[test]
    fn bubbles_split_off_the_notch() {
        let (x1, h) = (500.0, 30.0);
        let (cx, cy, r) = super::bubble(x1, h, 0, 0.0);
        assert!(cx + r <= x1, "tucked inside the notch before it splits");
        assert_eq!(cy, h / 2.0);
        assert!(r * 2.0 < h, "smaller than the notch, so it reads as detached");
        let (c0, _, r0) = super::bubble(x1, h, 0, 1.0);
        let (c1, _, r1) = super::bubble(x1, h, 1, 1.0);
        assert!(c0 - r0 >= x1 + super::NECK, "the neck has pinched off once detached");
        assert!(c1 - r1 > c0 + r0, "bubbles don't overlap");
        let (_, cy, rr) = super::bubble(x1, 200.0, 0, 0.5);
        assert!(rr <= 17.0 && cy <= 20.0, "stays bubble-sized while the shell grows");
    }

    #[test]
    fn sizes() {
        assert_eq!(super::fmt_size(1500), "2 KB");
        assert_eq!(super::fmt_size(2_500_000), "2.5 MB");
        assert_eq!(super::file_name("C:\\a\\b.txt"), "b.txt");
        assert_eq!(super::one_line("a\n  b", 10), "a b");
    }
}
