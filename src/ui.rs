//! Immediate-mode drawing. Reads `App`, records hit rects for the next input.
//!
//! Motion vocabulary borrowed from SwiftUI:
//! * blurReplace — content blurs + scales + fades between states
//! * matchedGeometryEffect — the tab highlight slides (and stretches) between tabs
//! * contentTransition(.numericText) — changed digits roll vertically
//! * symbolEffect(.bounce) / replace — icons pop in, play⇄pause morphs
//! * Apple Music lyrics — active line crisp, others dimmed and blurred by distance

use windows::core::Interface;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;

use crate::app::*;
use crate::gfx::*;
use crate::store::{local_at, mmss, now_ms, Phase, DAY_MS};

/// Seconds for looping animations (waves, pulsing dots). Epoch milliseconds don't fit an f32
/// (it rounds them to ~2 minutes, freezing every wave), so this counts from launch and wraps
/// hourly. ponytail: one invisible phase jump per hour.
fn clock() -> f32 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    (START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64() % 3600.0) as f32
}

/// Smooth, isolated crests leave the track itself straight. Each layer drifts at its own rate.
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

pub const LYRIC_LINE: f32 = 38.0;
pub const TODO_ROWS: usize = 4;
pub const TAB_STRIDE: f32 = 44.0;
const PAD: f32 = 22.0;
const TOP: f32 = 60.0; // content starts below the tab row
const PANEL_TOP: f32 = TOP - 4.0;
const PANEL_GAP: f32 = 9.0;
const PANEL_SLIDER_H: f32 = 40.0;
const PANEL_ACTION_H: f32 = 54.0;
const PANEL_BODY_H: f32 = 2.0 * (PANEL_SLIDER_H + PANEL_GAP) + PANEL_ACTION_H;
pub const PANEL_CONTROLS_H: f32 = PANEL_TOP + PANEL_BODY_H + 16.0;

const WHITE: Rgba = hex(0xFFFFFF, 1.0);
const DIM: Rgba = hex(0xFFFFFF, 0.6);
const FAINT: Rgba = hex(0xFFFFFF, 0.34);
const CARD: Rgba = hex(0xFFFFFF, 0.08);
const BLACK: Rgba = hex(0x000000, 1.0);
const ORANGE: Rgba = hex(0xFF9F0A, 1.0);
const GREEN: Rgba = hex(0x30D158, 1.0);
const CYAN: Rgba = hex(0x64D2FF, 1.0);
const BLUE: Rgba = hex(0x0A84FF, 1.0);
const RED: Rgba = hex(0xFF453A, 1.0);

const G_VOL: char = '\u{E767}';
const G_MUTE: char = '\u{E74F}';
const G_SUN: char = '\u{E706}';
const G_WIFI: char = '\u{E701}';
const G_HEADPHONES: char = '\u{E7F6}';
const G_SPEAKER: char = '\u{E7F5}';
const G_KEYBOARD: char = '\u{E765}';
const G_NOTE: char = '\u{E8D6}';
const G_FOLDER: char = '\u{E8B7}';
const G_DOC: char = '\u{E7C3}';
const G_TIMER: char = '\u{E916}';
const G_CLOSE: char = '\u{E711}';
const G_ADD: char = '\u{E710}';
const G_CHECK: char = '\u{E73E}';
const G_BELL: char = '\u{EA8F}';
const G_RESET: char = '\u{E72C}';
const G_COPY: char = '\u{E8C8}';

fn with_alpha(c: Rgba, a: f32) -> Rgba {
    [c[0], c[1], c[2], c[3] * a]
}

fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t, a[3] + (b[3] - a[3]) * t]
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

fn scaled<R>(g: &Gfx, s: f32, cx: f32, cy: f32, f: impl FnOnce() -> R) -> R {
    let old = g.push_xf(s, cx, cy, 0.0, 0.0);
    let r = f();
    g.set_xf(old);
    r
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
        PeekKind::Water => {
            let w = &a.store.water;
            ("Time for some water".into(), format!("{:.1} / {:.1} L", w.on(now_ms()) as f32 / 1000.0, w.goal_ml as f32 / 1000.0))
        }
        PeekKind::Focus(m) => (m.clone(), String::new()),
        PeekKind::Track => a.media.as_ref().map(|m| (m.title.clone(), m.artist.clone())).unwrap_or_default(),
        PeekKind::Prayer(name, when) => (format!("{name} prayer"), when.clone()),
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
        PeekKind::Converted(name, ok) => (name.clone(), if *ok { "Converted · on the shelf".into() } else { String::new() }),
        PeekKind::Copied(what, found) => (what.clone(), if *found { "Text copied".into() } else { "Try a bigger box".into() }),
        PeekKind::Transfer { peer, out, .. } => (format!("{} {peer}", if *out { "To" } else { "From" }), a.transfer_rate().0),
    }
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
            let glass = a.store.settings.glass;
            // Solid black when compact (the hardware-notch look); smoked frosted glass when open.
            let tint = if glass { mix(BLACK, [0.05, 0.05, 0.06, 0.62], smooth(rev)) } else { BLACK };
            let floating = a.store.settings.floating;
            // (the sign of the scale slot keys the shape cache on the style too)
            if let Some(key) = g.shape_changed([x0, w, h, a.r.value, if floating { -a.scale } else { a.scale }], tint) {
                if let Some(geo) = outline(g, a.scale, x0, w, h, a.r.value, floating).and_then(|o| o.cast::<ID2D1Geometry>().ok()) {
                    if g.set_shape(&geo, tint, if glass { smooth(rev) } else { 0.0 }).is_ok() {
                        g.shape_applied(key);
                    }
                }
            }
            if w > 1.0 && h > 1.0 {
                let ca = (1.0 - rev * 2.5).clamp(0.0, 1.0) * a.cfade.value.clamp(0.0, 1.0);
                if ca > 0.003 {
                    g.alpha.set(ca);
                    g.blurred((1.0 - ca) * 6.0, || compact(a, g, x0, w, h));
                }
                let ea = ((rev - 0.22) / 0.78).clamp(0.0, 1.0);
                if ea > 0.003 {
                    let e = smooth(ea);
                    let (tw, th) = a.page_size(a.page);
                    let l = CX - tw / 2.0;
                    let base = g.push_xf(0.93 + 0.07 * e, CX, 0.0, 0.0, -10.0 * (1.0 - e));
                    let mut ui = Ui { a, g, hits: &mut hits, live: a.expanded && ea > 0.6 };
                    g.blurred((1.0 - e) * 12.0, || {
                        g.alpha.set(e);
                        if a.page != Page::Ask {
                            ui.header(l, tw);
                        }
                        let pf = a.pfade.value.clamp(0.0, 1.0);
                        if let Some(pp) = a.prev_page.filter(|_| pf < 0.98) {
                            // blurReplace: outgoing page grows a little, blurs and fades.
                            let (pw, ph) = a.page_size(pp);
                            let live = std::mem::replace(&mut ui.live, false);
                            g.alpha.set(e * (1.0 - pf));
                            scaled(g, 1.0 + 0.04 * pf, CX, TOP, || g.blurred(pf * 10.0, || ui.page(pp, CX - pw / 2.0, pw, ph)));
                            ui.live = live;
                        }
                        g.alpha.set(e * pf);
                        scaled(g, 0.96 + 0.04 * pf, CX, TOP, || g.blurred((1.0 - pf) * 10.0, || ui.page(a.page, l, tw, th)));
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

// ---------------- vector glyphs ----------------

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

pub fn drop_icon(g: &Gfx, cx: f32, cy: f32, s: f32, c: Rgba) {
    let rr = s * 0.62;
    let base = cy + s * 0.28;
    if let Some(geo) = g.geometry(|p| unsafe {
        p.BeginFigure(v2(cx, cy - s), D2D1_FIGURE_BEGIN_FILLED);
        p.AddBezier(&D2D1_BEZIER_SEGMENT { point1: v2(cx + s * 0.2, cy - s * 0.55), point2: v2(cx + rr, base - s * 0.35), point3: v2(cx + rr, base) });
        p.AddArc(&D2D1_ARC_SEGMENT { point: v2(cx - rr, base), size: D2D_SIZE_F { width: rr, height: rr }, rotationAngle: 0.0, sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE, arcSize: D2D1_ARC_SIZE_SMALL });
        p.AddBezier(&D2D1_BEZIER_SEGMENT { point1: v2(cx - rr, base - s * 0.35), point2: v2(cx - s * 0.2, cy - s * 0.55), point3: v2(cx, cy - s) });
        p.EndFigure(D2D1_FIGURE_END_CLOSED);
    }) {
        g.fill_geom(&geo, c);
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
        g.icon('\u{E945}', x + w / 2.0 + 0.6, cy + 0.6, 11.5, hex(0x000000, 0.85));
        g.icon('\u{E945}', x + w / 2.0, cy, 9.5, WHITE);
    }
}

/// Frosted tile: a soft translucent fill and a hairline light along the top edge, like the
/// glass cards of iOS Control Center and One UI quick panels.
fn glass_tile(g: &Gfx, x: f32, y: f32, w: f32, h: f32, r: f32) {
    g.fill_rrect(x, y, w, h, r, hex(0xFFFFFF, 0.085));
    g.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, r, 1.0, hex(0xFFFFFF, 0.07));
}

/// Control-centre glyph: two switches.
fn panel_icon(g: &Gfx, cx: f32, cy: f32, c: Rgba) {
    for (dy, kx) in [(-3.5f32, 3.0f32), (3.5, -3.0)] {
        g.fill_rrect(cx - 7.0, cy + dy - 1.0, 14.0, 2.0, 1.0, with_alpha(c, 0.55));
        g.circle(cx + kx, cy + dy, 2.6, c);
    }
}

fn lines_icon(g: &Gfx, cx: f32, cy: f32, c: Rgba) {
    for (i, len) in [13.0, 8.0, 11.0].iter().enumerate() {
        let y = cy - 5.0 + i as f32 * 5.0;
        g.line(cx - 6.5, y, cx - 6.5 + len, y, 2.0, c);
    }
}

fn check_circle(g: &Gfx, cx: f32, cy: f32, c: Rgba) {
    g.stroke_circle(cx, cy, 7.5, 1.6, c);
    g.icon(G_CHECK, cx, cy + 0.5, 8.5, c);
}

fn fmt_size(n: u64) -> String {
    let s = n as f64;
    if s < 1e6 { format!("{:.0} KB", (s / 1e3).max(1.0)) } else if s < 1e9 { format!("{:.1} MB", s / 1e6) } else { format!("{:.2} GB", s / 1e9) }
}

fn file_name(p: &str) -> &str {
    p.rsplit(['\\', '/']).find(|s| !s.is_empty()).unwrap_or(p)
}

/// Text whose changed characters roll vertically (numericText content transition).
#[allow(clippy::too_many_arguments)]
fn roll_text(a: &App, g: &Gfx, key: &'static str, s: &str, x: f32, y: f32, w: f32, h: f32, size: f32, weight: i32, align: Align, c: Rgba) {
    let (from, to, p) = a.roll(key, s);
    if p >= 1.0 || from == to {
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

// ---------------- compact (collapsed) ----------------

fn compact(a: &App, g: &Gfx, x0: f32, w: f32, h: f32) {
    let x1 = x0 + w;
    let cy = h / 2.0;
    let pop = a.pop.value;
    if let Some(p) = &a.peek {
        return peek(a, g, &p.kind, x0, w, h);
    }
    privacy_dots(a, g, x1, cy);
    if a.previewing() {
        return scaled(g, pop, x0 + w / 2.0, cy, || eyes(a, g, x0 + w / 2.0, cy));
    }
    if a.focus.active() {
        let now = now_ms();
        let col = if matches!(a.focus.phase, Phase::Short | Phase::Long) { GREEN } else { ORANGE };
        let breath = if a.focus.running() { 0.55 + 0.45 * ((now % 4000) as f32 / 4000.0 * std::f32::consts::TAU).sin().abs() } else { 0.45 };
        let ix = x0 + 24.0;
        scaled(g, pop, ix, cy, || {
            g.stroke_circle(ix, cy, 8.5, 2.8, hex(0xFFFFFF, 0.16));
            g.arc(ix, cy, 8.5, 2.8, a.focus.progress(now), with_alpha(col, breath.max(0.75)));
            g.circle(ix, cy, 2.6 * breath, with_alpha(col, breath));
        });
        roll_text(a, g, "ctimer", &mmss(a.focus.left(now)), x1 - 96.0, 0.0, 76.0, h, 14.0, SEMIBOLD, Align::Right, col);
        return;
    }
    if let Some(line) = a.compact_lyric() {
        // Split notch: art | the sung line (blur-rolls between lines) | waveform.
        let s = h - 12.0;
        scaled(g, pop, x0 + 13.0 + s / 2.0, cy, || match &a.art {
            Some(img) => g.image(img, x0 + 13.0, 6.0, s, s, 7.0, 1.0),
            None => g.icon(G_NOTE, x0 + 13.0 + s / 2.0, cy, 12.0, DIM),
        });
        let tx = x0 + 22.0 + s;
        line_swap(a, g, "clyric", line, tx, 0.0, x1 - 56.0 - tx, h, 13.5, SEMIBOLD, WHITE);
        waveform(a, g, x1 - 44.0, cy, 0.8);
        return;
    }
    if a.playing() {
        let s = h - 10.0;
        scaled(g, pop, x0 + 12.0 + s / 2.0, cy, || match &a.art {
            Some(img) => g.image(img, x0 + 12.0, 5.0, s, s, 7.0, 1.0),
            None => g.icon(G_NOTE, x0 + 12.0 + s / 2.0, cy, 12.0, DIM),
        });
        waveform(a, g, x1 - 44.0, cy, 1.0);
        return;
    }
    if a.rest > 0 || a.waving {
        return scaled(g, pop, x0 + w / 2.0, cy, || eyes(a, g, x0 + w / 2.0, cy));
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
    let now = local_at(now_ms());
    roll_text(a, g, "clock", &now.hhmm(), x0 + 18.0, 0.0, 70.0, h, 14.0, SEMIBOLD, Align::Left, WHITE);
    if has {
        battery_icon(g, x1 - 44.0, cy, pct, ac);
        g.text(&format!("{pct}%"), x1 - 96.0, 0.0, 46.0, h, 12.5, MEDIUM, Align::Right, DIM);
    } else {
        const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        g.text(&format!("{} {}", DAYS[now.dow as usize % 7], now.day), x1 - 96.0, 0.0, 78.0, h, 12.5, MEDIUM, Align::Right, DIM);
    }
}

/// Five-bar equaliser in the album accent colour. Sum-of-sines per bar so it
/// never visibly loops; static when the live waveform is off.
fn waveform(a: &App, g: &Gfx, x: f32, cy: f32, scale: f32) {
    if a.store.settings.live_waveform {
        // Animated by the compositor: zero CPU here, smooth at any refresh rate.
        g.bars_at.set(Some(([x, cy, 16.0 * scale, g.alpha.get()], a.accent)));
        return;
    }
    for (i, k) in [0.45, 0.9, 0.62, 1.0, 0.55].iter().enumerate() {
        let bh = (4.0 + 12.0 * k) * scale;
        g.fill_rrect(x + i as f32 * 6.0, cy - bh / 2.0, 3.2, bh, 1.6, a.accent);
    }
}

/// Whole-line swap: the old line drifts up and fades while the new one rises
/// in (used for compact lyrics).
#[allow(clippy::too_many_arguments)]
fn line_swap(a: &App, g: &Gfx, key: &'static str, s: &str, x: f32, y: f32, w: f32, h: f32, size: f32, weight: i32, c: Rgba) {
    let (from, to, p) = a.roll(key, s);
    if p >= 1.0 || from == to {
        return g.text(&to, x, y, w, h, size, weight, Align::Center, c);
    }
    // Slide + fade only: a blur pass per frame here costs real CPU on 144 Hz+
    // displays for a difference nobody can see at this text size.
    let d = 10.0;
    faded(g, (1.0 - p) * (1.0 - p), || g.text(&from, x, y - d * p, w, h, size, weight, Align::Center, c));
    faded(g, p, || g.text(&to, x, y + d * (1.0 - p), w, h, size, weight, Align::Center, c));
}

fn peek(a: &App, g: &Gfx, k: &PeekKind, x0: f32, w: f32, h: f32) {
    let x1 = x0 + w;
    let cy = h / 2.0;
    let ix = x0 + 26.0;
    let pop = a.pop.value;
    if let PeekKind::Power { charging: true, .. } = k {
        // Charging: bolt pops in, a green fill sweeps up to the battery level.
        let lvl = a.level.value.clamp(0.0, 1.0);
        scaled(g, pop, ix, cy, || g.icon('\u{E945}', ix, cy, 15.0, GREEN));
        let (bx, bw) = (x0 + 50.0, w - 50.0 - 60.0);
        g.fill_rrect(bx, cy - 4.0, bw, 8.0, 4.0, hex(0x30D158, 0.18));
        g.fill_rrect(bx, cy - 4.0, (bw * lvl).max(8.0), 8.0, 4.0, GREEN);
        g.circle(bx + (bw * lvl).max(8.0) - 4.0, cy, 7.0, hex(0x30D158, 0.25 * (1.0 - lvl)));
        g.text(&format!("{}%", (lvl * 100.0).round()), x1 - 58.0, 0.0, 40.0, h, 13.5, SEMIBOLD, Align::Right, GREEN);
        return;
    }
    if let PeekKind::Transfer { peer, out, more } = k {
        // Live activity: direction arrow, who, a bar that glides (spring) between 10 Hz updates, speed and time left.
        let lvl = a.level.value.clamp(0.0, 1.0);
        let arrow = if *out { '\u{E898}' } else { '\u{E896}' }; // Segoe Fluent: upload / download
        scaled(g, pop, ix, cy, || g.icon(arrow, ix, cy, 14.0, BLUE));
        let name: String = peer.chars().take(18).collect();
        let nw = g.measure(&name, 12.5, SEMIBOLD).min(96.0);
        g.text(&name, x0 + 44.0, 0.0, nw + 2.0, h, 12.5, SEMIBOLD, Align::Left, WHITE);
        let (rate, left) = a.transfer_rate();
        let mut right = [rate, left].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
        if *more > 0 {
            right = format!("{right}  +{more}");
        }
        let rw = g.measure(&right, 11.5, MEDIUM).max(30.0) + 4.0;
        let bx = x0 + 52.0 + nw;
        let bw = (x1 - 18.0 - rw - 8.0 - bx).max(30.0);
        g.fill_rrect(bx, cy - 3.0, bw, 6.0, 3.0, hex(0x0A84FF, 0.22));
        g.fill_rrect(bx, cy - 3.0, (bw * lvl).max(6.0), 6.0, 3.0, BLUE);
        g.text(&right, x1 - 18.0 - rw, 0.0, rw, h, 11.5, MEDIUM, Align::Right, DIM);
        return;
    }
    if matches!(k, PeekKind::Volume | PeekKind::Brightness) {
        let lvl = a.level.value.clamp(0.0, 1.0);
        let icon = match k {
            PeekKind::Volume if a.muted || a.volume <= 0.001 => G_MUTE,
            PeekKind::Volume => G_VOL,
            _ => G_SUN,
        };
        scaled(g, pop, ix, cy, || g.icon(icon, ix, cy, 15.0, WHITE));
        let (bx, bw) = (x0 + 50.0, w - 50.0 - 60.0);
        g.fill_rrect(bx, cy - 3.5, bw, 7.0, 3.5, hex(0xFFFFFF, 0.18));
        g.fill_rrect(bx, cy - 3.5, (bw * lvl).max(7.0), 7.0, 3.5, WHITE);
        g.text(&format!("{}", (lvl * 100.0).round()), x1 - 54.0, 0.0, 34.0, h, 13.5, SEMIBOLD, Align::Right, DIM);
        return;
    }
    let (main, sub) = peek_text(a, k);
    scaled(g, pop, ix, cy, || match k {
        PeekKind::Caps(_) => g.text("⇪", ix - 10.0, 0.0, 20.0, h, 17.0, SEMIBOLD, Align::Center, WHITE),
        PeekKind::Lang(..) => g.icon(G_KEYBOARD, ix, cy, 16.0, WHITE),
        PeekKind::Power { charging, pct } => battery_icon(g, ix - 13.0, cy, *pct, *charging),
        PeekKind::LowBattery(p) => battery_icon(g, ix - 13.0, cy, *p, false),
        PeekKind::Net { online, .. } => {
            g.icon(G_WIFI, ix, cy, 16.0, if *online { WHITE } else { DIM });
            if !online {
                g.line(ix - 8.0, cy - 8.0, ix + 8.0, cy + 8.0, 1.8, RED);
            }
        }
        PeekKind::Output(n) => {
            let l = n.to_lowercase();
            let head = ["head", "airpod", "bud", "earphone", "hands-free", "wh-", "wf-", "beats"].iter().any(|s| l.contains(s));
            g.icon(if head { G_HEADPHONES } else { G_SPEAKER }, ix, cy, 16.0, WHITE);
        }
        PeekKind::Reminder(_) => g.icon(G_BELL, ix, cy, 16.0, ORANGE),
        PeekKind::Water => drop_icon(g, ix, cy, 8.5, CYAN),
        PeekKind::Focus(_) => g.icon(G_TIMER, ix, cy, 16.0, ORANGE),
        PeekKind::Track => match &a.art {
            Some(img) => g.image(img, ix - 12.0, cy - 12.0, 24.0, 24.0, 6.0, 1.0),
            None => g.icon(G_NOTE, ix, cy, 14.0, WHITE),
        },
        PeekKind::Prayer(..) => g.icon(G_MOON, ix, cy, 16.0, TEAL),
        PeekKind::Note(id) => match a.note_icons.get(id) {
            Some(img) => g.image(img, ix - 13.0, cy - 13.0, 26.0, 26.0, 7.0, 1.0),
            None => g.icon(G_BELL, ix, cy, 16.0, WHITE),
        },
        PeekKind::Privacy { cam, .. } => g.icon(if *cam { G_CAMERA } else { G_MIC }, ix, cy, 16.0, if *cam { GREEN } else { ORANGE }),
        PeekKind::Phone(..) | PeekKind::Code(..) => g.icon(G_PHONE, ix, cy, 16.0, BLUE),
        PeekKind::Event(..) => g.icon(G_CALENDAR, ix, cy, 15.0, BLUE),
        PeekKind::Converted(_, ok) => g.icon(G_DOC, ix, cy, 15.0, if *ok { GREEN } else { DIM }),
        PeekKind::Copied(_, found) => g.icon(G_COPY, ix, cy, 15.0, if *found { GREEN } else { DIM }),
        PeekKind::Volume | PeekKind::Brightness | PeekKind::Transfer { .. } => {}
    });
    let sub_c = match k {
        PeekKind::Caps(true) | PeekKind::Power { charging: true, .. } => GREEN,
        PeekKind::LowBattery(_) => RED,
        PeekKind::Reminder(_) => ORANGE,
        PeekKind::Prayer(..) => TEAL,
        _ => DIM,
    };
    let sub_w = if sub.is_empty() { 0.0 } else { g.measure(&sub, 12.5, MEDIUM).min(w * 0.4) + 6.0 };
    let tx = x0 + 50.0;
    g.text(&main, tx, 0.0, x1 - 20.0 - sub_w - tx, h, 14.0, SEMIBOLD, Align::Left, WHITE);
    if !sub.is_empty() {
        g.text(&sub, x1 - 20.0 - sub_w, 0.0, sub_w, h, 12.5, MEDIUM, Align::Right, sub_c);
    }
}

// ---------------- expanded ----------------

struct Ui<'a> {
    a: &'a App,
    g: &'a Gfx,
    hits: &'a mut Vec<([f32; 4], Act)>,
    live: bool,
}

impl Ui<'_> {
    fn hit(&mut self, r: [f32; 4], act: Act) {
        if self.live {
            self.hits.push((r, act));
        }
    }

    /// Hover/press feedback amount (springs, so it fades rather than flips).
    fn fb(&self, act: Act) -> (f32, f32) {
        (self.a.hov(act), self.a.prs(act))
    }

    /// Round button: soft hover disc, sinks on press, pops on release.
    fn round_button(&mut self, cx: f32, cy: f32, r: f32, act: Act, draw: impl FnOnce(&Gfx)) {
        let (h, p) = self.fb(act);
        let g = self.g;
        if h + p.max(0.0) > 0.001 {
            g.circle(cx, cy, r, hex(0xFFFFFF, 0.1 * h + 0.08 * p.max(0.0)));
        }
        scaled(g, 1.0 - 0.14 * p, cx, cy, || draw(g));
        self.hit([cx - r, cy - r, r * 2.0, r * 2.0], act);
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

    /// Four toggles, two level controls, and four shortcuts with a shared bottom edge.
    fn panel(&mut self, l: f32, w: f32) {
        match self.a.panel_view {
            1 => return self.panel_wifi(l, w),
            2 => return self.panel_bt(l, w),
            3 => return self.panel_tray(l, w),
            _ => {}
        }
        let (a, g) = (self.a, self.g);
        let (x, cw) = (l + PAD, w - PAD * 2.0);
        let top = PANEL_TOP;
        let gap = PANEL_GAP;
        // ---- connectivity block (2x2) ----
        let bw = 166.0;
        glass_tile(g, x, top, bw, PANEL_BODY_H, 22.0);
        let toggles: [(u8, char, &str, Option<bool>, Option<u8>); 4] = [
            (0, '\u{E701}', "Wi-Fi", a.radios.wifi, Some(1)),
            (1, '\u{E702}', "Bluetooth", a.radios.bluetooth, Some(2)),
            (2, if a.mic_muted == Some(true) { '\u{EC54}' } else { '\u{E720}' }, "Microphone", a.mic_muted.map(|m| !m), None),
            (3, '\u{E708}', "Stay awake", Some(a.awake), None),
        ];
        for (i, (n, glyph, label, on, list)) in toggles.iter().enumerate() {
            let cx = x + bw / 4.0 + (i % 2) as f32 * bw / 2.0;
            let cy = top + 30.0 + (i / 2) as f32 * PANEL_BODY_H / 2.0;
            let act = Act::Quick(*n);
            let (hv, pr) = self.fb(act);
            let active = on.unwrap_or(false);
            let fill = if on.is_none() { hex(0xFFFFFF, 0.06) } else if active { BLUE } else { hex(0xFFFFFF, 0.14 + 0.06 * hv) };
            scaled(g, 1.0 - 0.1 * pr, cx, cy, || {
                g.circle(cx, cy, 20.0, fill);
                g.icon(*glyph, cx, cy, 17.0, if on.is_none() { FAINT } else { WHITE });
            });
            if on.is_some() {
                self.hit([cx - 22.0, cy - 22.0, 44.0, 44.0], act);
            }
            // The label opens the list (iOS: long-press; here a click on the name).
            let lact = list.map(Act::PanelView);
            let lh = lact.map_or(0.0, |la| a.hov(la));
            let text = if list.is_some() { format!("{label}  \u{203A}") } else { label.to_string() };
            g.text(&text, cx - bw / 4.0, cy + 22.0, bw / 2.0, 18.0, 11.0, SEMIBOLD, Align::Center, mix(if on.is_none() { FAINT } else { DIM }, WHITE, lh));
            if let Some(la) = lact {
                self.hit([cx - bw / 4.0, cy + 22.0, bw / 2.0, 20.0], la);
            }
        }
        // ---- sliders ----
        let sx = x + bw + gap;
        let sw = cw - bw - gap;
        let vol = a.volume_level();
        let speaker = if a.muted || vol <= 0.001 { G_MUTE } else { G_VOL };
        for (k, (glyph, v)) in [(G_SUN, a.brightness), (speaker, vol)].into_iter().enumerate() {
            let sy = top + k as f32 * (PANEL_SLIDER_H + gap);
            let act = Act::QSlider(k as u8);
            let (hv, pr) = self.fb(act);
            let sh = PANEL_SLIDER_H + 2.0 * pr;
            let y0 = sy + (PANEL_SLIDER_H - sh) / 2.0;
            let filled = sw * v.clamp(0.0, 1.0);
            glass_tile(g, sx, y0, sw, sh, sh / 2.0);
            if filled > 0.0 {
                g.fill_rrect(sx, y0, filled, sh, filled.min(sh) / 2.0, hex(0xF5F5FA, 0.92 + 0.04 * hv));
            }
            let label = format!("{}%", (v * 100.0).round() as i32);
            let ink = hex(0x15151D, 0.86);
            g.icon(glyph, sx + 23.0, y0 + sh / 2.0, 17.0, if filled > 32.0 { ink } else { WHITE });
            g.text(&label, sx + sw - 56.0, y0, 40.0, sh, 12.5, SEMIBOLD, Align::Right, if filled > sw - 16.0 { ink } else { WHITE });
            self.hit([sx, sy, sw, PANEL_SLIDER_H], act);
        }
        // ---- tiles ----
        let ty = top + 2.0 * (PANEL_SLIDER_H + gap);
        let th = PANEL_ACTION_H;
        let tiles = [
            (Act::Quick(4), '\u{E793}', "Dark", a.dark),
            (Act::Quick(5), '\u{E8C6}', "Snip", false),
            (Act::OpenAsk, '*', "Ask", false),
            (Act::PanelView(3), '\u{E70E}', "Tray", false),
        ];
        let n = tiles.len() as f32;
        let tw = (sw - gap * (n - 1.0)) / n;
        for (i, (act, glyph, label, on)) in tiles.iter().enumerate() {
            let tx = sx + i as f32 * (tw + gap);
            let (hv, pr) = self.fb(*act);
            let cx = tx + tw / 2.0;
            scaled(g, 1.0 - 0.08 * pr, cx, ty + th / 2.0, || {
                if *on {
                    g.fill_rrect(tx, ty, tw, th, 15.0, hex(0xF5F5FA, 0.92));
                } else {
                    glass_tile(g, tx, ty, tw, th, 15.0);
                    if hv > 0.01 {
                        g.fill_rrect(tx, ty, tw, th, 15.0, hex(0xFFFFFF, 0.06 * hv));
                    }
                }
                let ic = if *on { hex(0x000000, 0.8) } else { WHITE };
                if *glyph == '*' {
                    sparkle(g, cx, ty + th / 2.0 - 9.0, 7.5, PURPLE);
                } else {
                    g.icon(*glyph, cx, ty + th / 2.0 - 9.0, 18.0, ic);
                }
                g.text(label, tx, ty + th / 2.0 + 4.0, tw, 16.0, 11.0, SEMIBOLD, Align::Center, if *on { hex(0x000000, 0.75) } else { DIM });
            });
            self.hit([tx, ty, tw, th], *act);
        }
    }

    /// Back button, title and an optional action at the top of a panel sub-view.
    fn panel_head(&mut self, x: f32, cw: f32, title: &str, action: Option<(Act, char)>) {
        let (a, g) = (self.a, self.g);
        let top = TOP - 4.0;
        let c = mix(DIM, WHITE, a.hov(Act::PanelView(0)));
        self.round_button(x + 16.0, top + 16.0, 16.0, Act::PanelView(0), |g| g.icon('\u{E76B}', x + 16.0, top + 16.0, 13.0, c));
        g.text(title, x + 42.0, top, cw - 120.0, 32.0, 17.0, BOLD, Align::Left, WHITE);
        if a.panel_busy() {
            let t = clock();
            for i in 0..3 {
                let p = if a.anim_ok {
                    ((t * 4.0 - i as f32 * 0.5).sin() * 0.5 + 0.5).powf(2.0)
                } else {
                    0.5
                };
                g.circle(x + cw - 92.0 + i as f32 * 9.0, top + 16.0, 2.6, hex(0xFFFFFF, 0.25 + 0.6 * p));
            }
        }
        if let Some((act, glyph)) = action.filter(|(act, _)| *act != Act::BtScan || !a.bt_busy) {
            let c = mix(DIM, WHITE, a.hov(act));
            self.round_button(x + cw - 52.0, top + 16.0, 16.0, act, |g| g.icon(glyph, x + cw - 52.0, top + 16.0, 13.0, c));
        }
        let c = mix(DIM, WHITE, a.hov(Act::ConnSettings));
        if action.is_some() {
            self.round_button(x + cw - 16.0, top + 16.0, 16.0, Act::ConnSettings, |g| g.icon('\u{E713}', x + cw - 16.0, top + 16.0, 13.0, c));
        }
    }

    /// A list row in a panel sub-view.
    fn panel_row(&mut self, x: f32, y: f32, cw: f32, visible: (f32, f32), act: Act, glyph: char, title: &str, sub: &str, right: &str, highlight: bool) {
        let (hv, pr) = self.fb(act);
        let g = self.g;
        scaled(g, 1.0 - 0.02 * pr, x + cw / 2.0, y + 20.0, || {
            g.fill_rrect(x, y, cw, 40.0, 14.0, hex(0xFFFFFF, if highlight { 0.14 } else { 0.06 + 0.06 * hv }));
            g.icon(glyph, x + 22.0, y + 20.0, 16.0, if highlight { BLUE } else { WHITE });
            g.text(title, x + 44.0, y + if sub.is_empty() { 0.0 } else { 3.0 }, cw - 160.0, if sub.is_empty() { 40.0 } else { 20.0 }, 13.5, SEMIBOLD, Align::Left, WHITE);
            if !sub.is_empty() {
                g.text(sub, x + 44.0, y + 20.0, cw - 160.0, 17.0, 11.5, MEDIUM, Align::Left, DIM);
            }
            g.text(right, x + cw - 150.0, y, 136.0, 40.0, 12.0, SEMIBOLD, Align::Right, if highlight { GREEN } else { FAINT });
        });
        let top = y.max(visible.0);
        let bottom = (y + 40.0).min(visible.1);
        if top < bottom && (!matches!(act, Act::BtDev(_)) || !self.a.bt_busy) {
            self.hit([x, top, cw, bottom - top], act);
        }
    }

    fn panel_wifi(&mut self, l: f32, w: f32) {
        let (x, cw) = (l + PAD, w - PAD * 2.0);
        self.panel_head(x, cw, "Wi-Fi", Some((Act::WifiScan, '\u{E72C}')));
        let a = self.a;
        let g = self.g;
        let y0 = TOP + 38.0;
        let area = 278.0 - y0 - 12.0;
        // Password for a secured network, right in the panel.
        if let Some(ssid) = &a.wifi_pw {
            let fy = y0;
            g.fill_rrect(x, fy, cw, 44.0, 14.0, hex(0xFFFFFF, 0.1));
            g.stroke_rrect(x, fy, cw, 44.0, 14.0, 1.3, with_alpha(BLUE, 0.9));
            g.icon('\u{E72E}', x + 22.0, fy + 22.0, 15.0, DIM);
            let dots: String = "\u{2022}".repeat(a.edit.text.len());
            let shown = if dots.is_empty() { format!("Password for {ssid}") } else { dots };
            g.text(&shown, x + 44.0, fy, cw - 120.0, 44.0, 14.0, MEDIUM, Align::Left, if a.edit.text.is_empty() { FAINT } else { WHITE });
            g.text("Enter to join · Esc", x + cw - 160.0, fy, 146.0, 44.0, 11.5, MEDIUM, Align::Right, FAINT);
            return;
        }
        match &a.wifi {
            None => g.text("Looking for networks…", x, y0, cw, 40.0, 13.0, MEDIUM, Align::Center, FAINT),
            Some(Err(e)) => {
                g.text(e, x + 10.0, y0, cw - 20.0, 60.0, 12.5, MEDIUM, Align::Center, DIM);
            }
            Some(Ok(list)) => {
                let max = (list.len() as f32 * 44.0 - area).max(0.0);
                let scroll = a.panel_scroll.min(max);
                g.clip(x - 2.0, y0, cw + 4.0, area);
                for (i, n) in list.iter().enumerate() {
                    let y = y0 + i as f32 * 44.0 - scroll;
                    if y + 40.0 < y0 || y > y0 + area {
                        continue;
                    }
                    let glyph = match n.bars {
                        0 | 1 => '\u{E872}',
                        2 => '\u{E873}',
                        3 => '\u{E874}',
                        _ => '\u{E701}',
                    };
                    let right = if n.connected { "Connected" } else if n.secure { "\u{1F512}" } else { "Open" };
                    let right = if right == "\u{1F512}" { "Secured" } else { right };
                    self.panel_row(x, y, cw, (y0, y0 + area), Act::WifiNet(i as u8), glyph, &n.ssid, "", right, n.connected);
                }
                g.unclip();
            }
        }
        if let Some(note) = &a.wifi_note {
            g.text(note, x, 278.0 - 30.0, cw, 18.0, 11.5, SEMIBOLD, Align::Center, DIM);
        }
    }

    fn panel_bt(&mut self, l: f32, w: f32) {
        let (x, cw) = (l + PAD, w - PAD * 2.0);
        self.panel_head(x, cw, "Bluetooth", Some((Act::BtScan, '\u{E72C}')));
        let a = self.a;
        let g = self.g;
        let y0 = TOP + 38.0;
        let area = 278.0 - y0 - 30.0;
        if a.bt.is_empty() && a.bt_note.is_none() {
            g.text(if a.bt_busy { "Loading paired devices…" } else { "No devices yet. Click ⟳ to scan." }, x, y0, cw, 40.0, 13.0, MEDIUM, Align::Center, FAINT);
        }
        let max = (a.bt.len() as f32 * 44.0 - area).max(0.0);
        let scroll = a.panel_scroll.min(max);
        g.clip(x - 2.0, y0, cw + 4.0, area);
        for (i, d) in a.bt.iter().enumerate() {
            let y = y0 + i as f32 * 44.0 - scroll;
            if y + 40.0 < y0 || y > y0 + area {
                continue;
            }
            let (sub, right) = match (d.paired, d.connected) {
                (true, true) => ("Paired", "Connected"),
                (true, false) => ("Paired", "Connect \u{203A}"),
                _ => ("Nearby", "Pair"),
            };
            self.panel_row(x, y, cw, (y0, y0 + area), Act::BtDev(i), '\u{E702}', &d.name, sub, right, d.connected);
        }
        g.unclip();
        if let Some(note) = &a.bt_note {
            let y = if a.bt.is_empty() { y0 + 11.0 } else { 278.0 - 30.0 };
            g.text(note, x, y, cw, 18.0, 11.5, SEMIBOLD, Align::Center, DIM);
        }
    }

    /// Hidden tray icons, like the taskbar's ^ flyout: click = the app's click, right-click = its menu.
    fn panel_tray(&mut self, l: f32, w: f32) {
        let (x, cw) = (l + PAD, w - PAD * 2.0);
        self.panel_head(x, cw, "Hidden icons", None);
        let a = self.a;
        let g = self.g;
        let y0 = TOP + 44.0;
        if a.tray.is_empty() {
            g.text("No hidden icons right now", x, y0, cw, 40.0, 13.0, MEDIUM, Align::Center, FAINT);
            return;
        }
        let per = 8usize;
        let cell = (cw - 7.0 * 12.0) / per as f32;
        for (i, (name, _, img)) in a.tray.iter().enumerate() {
            let (col, row) = ((i % per) as f32, (i / per) as f32);
            let ix = x + col * (cell + 12.0);
            let iy = y0 + row * (cell + 12.0);
            let act = Act::Tray(i as u8);
            let (hv, pr) = self.fb(act);
            let (cx, cy) = (ix + cell / 2.0, iy + cell / 2.0);
            scaled(g, 1.0 - 0.1 * pr, cx, cy, || {
                glass_tile(g, ix, iy, cell, cell, 18.0);
                if hv > 0.01 {
                    g.fill_rrect(ix, iy, cell, cell, 18.0, hex(0xFFFFFF, 0.08 * hv));
                }
                match img {
                    Some(im) => g.image(im, cx - 13.0, cy - 13.0, 26.0, 26.0, 4.0, 1.0),
                    None => {
                        let ini: String = name.chars().take(1).collect();
                        g.text(&ini, ix, iy, cell, cell, 16.0, BOLD, Align::Center, WHITE);
                    }
                }
            });
            if hv > 0.5 {
                let tw = g.measure(name, 11.5, MEDIUM).min(240.0) + 18.0;
                let tx = (cx - tw / 2.0).clamp(x, x + cw - tw);
                g.fill_rrect(tx, iy + cell + 4.0, tw, 24.0, 12.0, hex(0x2C2C2E, 0.97));
                g.text(name, tx, iy + cell + 4.0, tw, 24.0, 11.5, MEDIUM, Align::Center, WHITE);
            }
            self.hit([ix, iy, cell, cell], act);
        }
        g.text("Click: open · Right-click: app actions", x, 278.0 - 30.0, cw, 18.0, 11.0, MEDIUM, Align::Center, FAINT);
    }

    /// Islet Companion pairing: the QR (Play Store link with the pairing secret) and how-to.
    fn pair(&mut self, l: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let (x, cw) = (l + PAD, w - PAD * 2.0);
        let side = h - TOP - 14.0;
        let Some(qr) = &a.pair_qr else {
            g.text("Couldn't make a pairing code: no network?", x, TOP + 10.0, cw, 20.0, 14.0, SEMIBOLD, Align::Left, WHITE);
            return;
        };
        let (qx, full) = draw_qr(g, a.scale, qr, x, TOP + side / 2.0 - 4.0, side);
        let tx = qx + full + 20.0;
        let tw = x + cw - tx;
        g.text("Pair your Android phone", tx, TOP + 4.0, tw, 22.0, 16.0, SEMIBOLD, Align::Left, WHITE);
        let steps = [
            "1  Scan with the phone's camera",
            "2  Install Islet Companion from Google Play",
            "3  Open it: it connects by itself",
        ];
        for (i, s) in steps.iter().enumerate() {
            g.text(s, tx, TOP + 36.0 + i as f32 * 22.0, tw, 20.0, 13.0, MEDIUM, Align::Left, DIM);
        }
        g.text("Already installed? Tap Scan in the app. Same Wi-Fi as this PC.", tx, TOP + 110.0, tw, 34.0, 11.5, REGULAR, Align::Left, FAINT);
        self.text_button([tx - 6.0, TOP + side - 26.0, 64.0, 22.0], "Done", Act::Close);
    }

    /// Pairing card: QR on white (pixel-snapped so phones read it instantly), then how-to and stop.
    fn phone_card(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        g.fill_rrect(x, y, w, h, 18.0, hex(0xFFFFFF, 0.06));
        let Some(url) = &a.share_url else {
            g.text("Couldn't start sharing", x + 18.0, y + 20.0, w - 36.0, 20.0, 14.0, SEMIBOLD, Align::Left, WHITE);
            g.text("Another app may be using ports 47800–47809, or there's no network.", x + 18.0, y + 42.0, w - 36.0, 40.0, 12.5, REGULAR, Align::Left, DIM);
            return;
        };
        if let Some(qr) = &a.share_qr {
            let (qx, full) = draw_qr(g, a.scale, qr, x + 6.0, y + h / 2.0, h - 12.0);
            let tx = qx + full + 16.0;
            let tw = x + w - tx - 12.0;
            g.text("Scan with your phone", tx, y + 10.0, tw, 20.0, 14.0, SEMIBOLD, Align::Left, WHITE);
            g.text("Same Wi-Fi · no app needed", tx, y + 30.0, tw, 34.0, 11.5, REGULAR, Align::Left, DIM);
            let host = url.trim_start_matches("http://").split('/').next().unwrap_or("");
            g.text(host, tx, y + 66.0, tw, 16.0, 11.5, MEDIUM, Align::Left, FAINT);
            self.text_button([tx - 6.0, y + h - 30.0, 92.0, 22.0], "Stop sharing", Act::PhoneStop);
        }
    }

    fn text_button(&mut self, r: [f32; 4], label: &str, act: Act) {
        let (h, _) = self.fb(act);
        self.g.text(label, r[0], r[1], r[2], r[3], 12.5, MEDIUM, Align::Center, mix(FAINT, WHITE, h));
        self.hit(r, act);
    }

    fn page(&mut self, p: Page, l: f32, w: f32, h: f32) {
        match p {
            Page::Media => self.media(l, w, h),
            Page::Shelf => self.shelf(l, w, h),
            Page::Focus => self.focus(l),
            Page::Water => self.water(l, w),
            Page::Todo => self.todo(l, w),
            Page::Today => self.today(l, w),
            Page::Widgets => self.widgets(l, w),
            Page::Prayer => self.prayer(l, w),
            Page::Ask => self.ask(l, w, h),
            Page::Mirror => self.mirror(l, w, h),
            Page::Incoming => self.incoming(l, w),
            Page::Pair => self.pair(l, w, h),
            Page::Panel => self.panel(l, w),
            Page::SendTo => self.send_to(l, w, h),
            Page::Transfers => self.transfers(l, w),
        }
    }

    fn header(&mut self, l: f32, w: f32) {
        let (a, g) = (self.a, self.g);
        // Tabs keep the standard-width position even when a page (lyrics) is wider,
        // so they never slide out from under the cursor.
        let x0 = CX - PAGE_W / 2.0 + PAD - 4.0;
        // Matched-geometry highlight: slides with a bouncy spring and stretches with speed.
        let stretch = (a.tab_x.vel.abs() * 0.022).min(18.0);
        g.fill_rrect(x0 + a.tab_x.value - stretch / 2.0, 12.0, 40.0 + stretch, 32.0, 12.0, hex(0xFFFFFF, 0.15));
        for (i, p) in a.pages().iter().enumerate() {
            let act = Act::Tab(*p);
            let x = x0 + i as f32 * TAB_STRIDE;
            let active = a.page == *p;
            let (hv, pr) = self.fb(act);
            if !active && hv > 0.001 {
                g.fill_rrect(x, 12.0, 40.0, 32.0, 12.0, hex(0xFFFFFF, 0.07 * hv));
            }
            let c = if active { WHITE } else { mix(DIM, WHITE, hv * 0.6) };
            let (cx, cy) = (x + 20.0, 28.0);
            scaled(g, 1.0 - 0.1 * pr, cx, cy, || match p {
                Page::Media => g.icon(G_NOTE, cx, cy, 15.0, c),
                Page::Shelf => g.icon(G_FOLDER, cx, cy, 15.0, c),
                Page::Focus => g.icon(G_TIMER, cx, cy, 15.0, c),
                Page::Water => drop_icon(g, cx, cy + 0.5, 7.5, c),
                Page::Todo => check_circle(g, cx, cy, c),
                Page::Today => g.icon(G_CALENDAR, cx, cy, 15.0, c),
                Page::Widgets => tiles_icon(g, cx, cy, c),
                Page::Prayer => g.icon(G_MOON, cx, cy, 15.0, c),
                Page::Ask | Page::Mirror | Page::Incoming | Page::Pair | Page::Panel | Page::SendTo | Page::Transfers => {}
            });
            self.hit([x, 12.0, 40.0, 32.0], act);
        }
        // Status and window actions share the same alignment on every page.
        let r = l + w - PAD;
        let now = local_at(now_ms());
        roll_text(a, g, "hclock", &now.hhmm(), r - 44.0, 12.0, 44.0, 32.0, 14.0, SEMIBOLD, Align::Right, DIM);
        let (has, pct, ac) = a.battery;
        let mut gx = r - 66.0;
        if has {
            let bx = r - 44.0 - 8.0 - 27.0;
            battery_icon(g, bx, 28.0, pct, ac);
            g.text(&format!("{pct}%"), bx - 40.0, 12.0, 36.0, 32.0, 12.5, MEDIUM, Align::Right, DIM);
            gx = bx - 40.0 - 20.0;
        }
        let c = mix(DIM, WHITE, a.hov(Act::OpenSettings));
        self.round_button(gx, 28.0, 15.0, Act::OpenSettings, |g| g.icon(G_GEAR, gx, 28.0, 14.0, c));
        let px = gx - 34.0;
        let on = a.page == Page::Panel;
        if (on || a.page == Page::Mirror) && a.store.settings.mirror_button {
            let mx = px - 27.0;
            let c = if a.page == Page::Mirror { WHITE } else { mix(DIM, WHITE, a.hov(Act::Mirror)) };
            self.round_button(mx, 28.0, 11.0, Act::Mirror, |g| g.icon(G_CAMERA, mx, 28.0, 14.0, c));
        }
        let c = if on { WHITE } else { mix(DIM, WHITE, a.hov(Act::Panel)) };
        if on {
            g.circle(px, 28.0, 15.0, hex(0xFFFFFF, 0.16));
        }
        self.round_button(px, 28.0, 15.0, Act::Panel, |g| panel_icon(g, px, 28.0, c));
    }

    fn media(&mut self, l: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let Some(m) = &a.media else {
            g.icon(G_NOTE, l + w / 2.0, TOP + 32.0, 24.0, FAINT);
            g.text("Nothing playing", l, TOP + 54.0, w, 24.0, 16.0, SEMIBOLD, Align::Center, WHITE);
            g.text("Play something in Spotify, YouTube or any player", l, TOP + 78.0, w, 20.0, 13.0, REGULAR, Align::Center, DIM);
            return;
        };
        let mw = if a.lyrics_on { 470.0 } else { w };
        let (ax, ay, s) = (l + PAD, TOP, 108.0);
        match &a.art {
            Some(img) => g.image(img, ax, ay, s, s, 18.0, 1.0),
            None => {
                g.fill_rrect(ax, ay, s, s, 18.0, hex(0xFFFFFF, 0.1));
                g.icon(G_NOTE, ax + s / 2.0, ay + s / 2.0, 30.0, DIM);
            }
        }
        let tx = ax + s + 20.0;
        let tw = l + mw - PAD - tx;
        // lyrics toggle
        let (lx, ly) = (l + mw - PAD - 17.0, TOP + 15.0);
        if a.lyrics_on {
            g.circle(lx, ly, 17.0, hex(0xFFFFFF, 0.16));
        }
        self.round_button(lx, ly, 17.0, Act::Lyrics, |g| lines_icon(g, lx, ly, if a.lyrics_on { WHITE } else { DIM }));

        g.text(&m.title, tx, TOP + 2.0, tw - 44.0, 26.0, 18.0, SEMIBOLD, Align::Left, WHITE);
        let sub = match (m.artist.is_empty(), m.app.is_empty()) {
            (false, false) => format!("{} · {}", m.artist, m.app),
            (false, true) => m.artist.clone(),
            (true, _) => m.app.clone(),
        };
        g.text(&sub, tx, TOP + 28.0, tw - 44.0, 20.0, 14.0, REGULAR, Align::Left, DIM);

        // scrubber
        let py = TOP + 64.0;
        let mut pos = m.position();
        if let Some(sx) = a.scrub {
            pos = (((sx - tx) / tw).clamp(0.0, 1.0) * m.dur_ms as f32) as i64;
        }
        let f = if m.dur_ms > 0 { pos as f32 / m.dur_ms as f32 } else { 0.0 };
        let hv = if a.scrub.is_some() { 1.0 } else { a.hov(Act::Seek) };
        let accent = if a.art.is_some() { mix(a.accent, WHITE, 0.10) } else { hex(0xEA41C9, 1.0) };
        let time = if a.anim_ok { clock() } else { 0.0 };
        media_progress(g, tx, py, tw, f, hv, (time, a.play_morph.value.clamp(0.0, 1.0)), accent, m.can_seek || f > 0.0);
        if m.can_seek {
            self.hit([tx - 8.0, py - 12.0, tw + 16.0, 24.0], Act::Seek);
        }
        if m.dur_ms > 0 {
            g.text(&mmss(pos), tx, py + 8.0, 80.0, 18.0, 12.0, MEDIUM, Align::Left, DIM);
            g.text(&mmss(m.dur_ms), tx + tw - 80.0, py + 8.0, 80.0, 18.0, 12.0, MEDIUM, Align::Right, DIM);
        }
        // transport
        let (cx, cy) = (tx + tw / 2.0, TOP + 112.0);
        self.round_button(cx - 64.0, cy, 20.0, Act::Prev, |g| skip_glyph(g, cx - 64.0, cy, 22.0, -1.0, WHITE));
        let pm = a.play_morph.value.clamp(0.0, 1.0);
        self.round_button(cx, cy, 25.0, Act::Toggle, |g| {
            // symbol replace: play and pause cross-scale through each other
            if pm < 0.999 {
                faded(g, 1.0 - pm, || scaled(g, 1.0 - 0.45 * pm, cx, cy, || play_glyph(g, cx, cy, 24.0, WHITE)));
            }
            if pm > 0.001 {
                faded(g, pm, || scaled(g, 0.55 + 0.45 * pm, cx, cy, || pause_glyph(g, cx, cy, 22.0, WHITE)));
            }
        });
        self.round_button(cx + 64.0, cy, 20.0, Act::Next, |g| skip_glyph(g, cx + 64.0, cy, 22.0, 1.0, WHITE));
        if a.lyrics_on {
            self.lyrics(l + mw, w - mw, h);
        }
    }

    /// Apple-Music-style: the sung line is crisp; others dim and blur with distance.
    fn lyrics(&mut self, px: f32, pw: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let (x, w, top, bot) = (px, pw - PAD, TOP - 4.0, h - 14.0);
        let cy = top + (bot - top) * 0.42;
        let msg = |t: &str| g.text(t, x, top, w, bot - top, 14.0, MEDIUM, Align::Center, DIM);
        if !a.store.settings.lyrics {
            return msg("Lyrics are off (right-click to enable)");
        }
        let (Some(l), Some(m)) = (&a.lyrics, &a.media) else { return msg("Looking for lyrics…") };
        if l.lines.is_empty() {
            return msg("No synced lyrics for this song");
        }
        let active = l.active(m.position() + 250);
        for (i, (t, line)) in l.lines.iter().enumerate() {
            let y = cy + i as f32 * LYRIC_LINE - a.lscroll.value - LYRIC_LINE / 2.0;
            if y < top - LYRIC_LINE || y > bot {
                continue;
            }
            let edge = ((y - top) / LYRIC_LINE).min((bot - y - LYRIC_LINE) / LYRIC_LINE).clamp(-1.0, 0.0) + 1.0;
            let d = ((y + LYRIC_LINE / 2.0 - cy) / LYRIC_LINE).abs();
            let is_act = active == Some(i);
            let act = Act::Line(*t);
            let hv = self.a.hov(act);
            let alpha = if is_act { 1.0 } else { (0.42 - d * 0.06).max(0.14) + 0.4 * hv } * edge;
            let text = if line.is_empty() { "♪" } else { line.as_str() };
            let blur = if is_act { 0.0 } else { (d * 1.1).min(3.5) * (1.0 - hv) };
            let s = if is_act { 1.0 } else { 0.94 };
            faded(g, alpha, || {
                scaled(g, s, x, y + LYRIC_LINE / 2.0, || {
                    g.blurred(blur, || g.text(text, x, y, w / s, LYRIC_LINE, 19.0, BOLD, Align::Left, WHITE));
                });
            });
            if y > top && y + LYRIC_LINE < bot {
                self.hit([x - 6.0, y, w + 6.0, LYRIC_LINE], act);
            }
        }
    }

    fn shelf(&mut self, l: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let split = l + 384.0;
        g.text("Shelf", l + PAD + 2.0, TOP - 8.0, 120.0, 20.0, 12.5, SEMIBOLD, Align::Left, DIM);
        let shelf = &a.store.shelf;
        let (ax, ay, aw, ah) = (l + PAD - 4.0, TOP + 16.0, split - l - PAD - 14.0, h - TOP - 32.0);
        // Phone sharing: a small button; when on, a live dot. Opens the pairing QR card.
        let sharing = a.share_url.is_some();
        let (pb, _) = self.fb(Act::Phone);
        let px = if shelf.is_empty() || a.show_qr { split - 84.0 } else { split - 140.0 };
        g.fill_rrect(px, TOP - 9.0, 70.0, 22.0, 11.0, hex(0xFFFFFF, if a.show_qr { 0.16 } else { 0.06 + 0.08 * pb }));
        g.icon(G_PHONE, px + 14.0, TOP + 2.0, 11.0, if sharing { BLUE } else { DIM });
        g.text("Phone", px + 24.0, TOP - 9.0, 42.0, 22.0, 12.0, SEMIBOLD, Align::Left, if sharing { WHITE } else { DIM });
        self.hit([px, TOP - 9.0, 70.0, 22.0], Act::Phone);
        if a.show_qr {
            self.phone_card(ax, ay, aw, ah);
        } else if !shelf.is_empty() {
            self.text_button([split - 70.0, TOP - 8.0, 56.0, 20.0], "Clear", Act::ShelfClear);
        }
        if a.dragging_files {
            g.fill_rrect(ax, ay, aw, ah, 18.0, hex(0x0A84FF, if a.drop_send { 0.05 } else { 0.16 }));
            g.stroke_rrect(ax, ay, aw, ah, 18.0, 1.6, if a.drop_send { hex(0xFFFFFF, 0.2) } else { BLUE });
        }
        if a.show_qr {
            // card drawn above; shelf items return when the card closes
        } else if shelf.is_empty() {
            if !a.dragging_files {
                g.stroke_rrect(ax, ay, aw, ah, 18.0, 1.2, hex(0xFFFFFF, 0.16));
            }
            g.icon(G_FOLDER, ax + aw / 2.0, ay + ah / 2.0 - 14.0, 20.0, DIM);
            g.text("Drop files here to keep them close", ax, ay + ah / 2.0 + 4.0, aw, 20.0, 13.0, MEDIUM, Align::Center, DIM);
        } else {
            let fit = ((aw + 4.0) / 72.0) as usize;
            let shown = if shelf.len() > fit { fit - 1 } else { fit };
            for (i, p) in shelf.iter().take(shown).enumerate() {
                let tx = ax + i as f32 * 72.0;
                let act = Act::ShelfItem(i);
                let (hv, pr) = self.fb(act);
                let hv = hv.max(a.hov(Act::ShelfRemove(i)));
                scaled(g, 1.0 - 0.06 * pr, tx + 34.0, ay + ah / 2.0, || {
                    if hv > 0.001 {
                        g.fill_rrect(tx, ay, 68.0, ah, 14.0, hex(0xFFFFFF, 0.08 * hv));
                    }
                    match a.thumbs.get(&path_key(p)) {
                        Some(img) => g.image(img, tx + 8.0, ay + 10.0, 52.0, 52.0, 10.0, 1.0),
                        None => g.icon(G_DOC, tx + 34.0, ay + 36.0, 24.0, DIM),
                    }
                    g.text(file_name(p), tx + 2.0, ay + 68.0, 64.0, 18.0, 11.5, MEDIUM, Align::Center, WHITE);
                });
                self.hit([tx, ay, 68.0, ah], act);
                if hv > 0.01 {
                    let (rx, ry) = (tx + 60.0, ay + 8.0);
                    faded(g, hv, || {
                        g.circle(rx, ry, 9.0, hex(0x3A3A3C, 1.0));
                        g.icon(G_CLOSE, rx, ry, 7.5, WHITE);
                    });
                    self.hit([rx - 10.0, ry - 10.0, 20.0, 20.0], Act::ShelfRemove(i));
                }
            }
            if shelf.len() > shown {
                let mx = ax + shown as f32 * 72.0;
                g.fill_rrect(mx, ay, 68.0, ah, 14.0, CARD);
                g.text(&format!("+{}", shelf.len() - shown), mx, ay, 68.0, ah, 16.0, SEMIBOLD, Align::Center, DIM);
            }
        }
        // clipboard history
        let cx = split + 2.0;
        let cw = l + w - PAD - cx;
        if a.dragging_files && a.qs_on {
            // Dropping here sends to a phone with Quick Share instead of keeping the files.
            let hot = a.drop_send;
            g.fill_rrect(cx, ay, cw, ah, 18.0, hex(0x0A84FF, if hot { 0.16 } else { 0.05 }));
            g.stroke_rrect(cx, ay, cw, ah, 18.0, 1.6, if hot { BLUE } else { hex(0xFFFFFF, 0.2) });
            g.icon(G_PHONE, cx + cw / 2.0, ay + ah / 2.0 - 14.0, 20.0, if hot { WHITE } else { DIM });
            g.text("Send to phone", cx, ay + ah / 2.0 + 4.0, cw, 20.0, 13.0, MEDIUM, Align::Center, if hot { WHITE } else { DIM });
            self.hit([cx, ay, cw, ah], Act::DropSend);
            return;
        }
        g.text("Clipboard", cx + 6.0, TOP - 8.0, 120.0, 20.0, 12.5, SEMIBOLD, Align::Left, DIM);
        if !a.store.settings.clipboard_history {
            g.text("History is off", cx + 6.0, TOP + 16.0, cw, 30.0, 13.0, MEDIUM, Align::Left, FAINT);
            return;
        }
        if a.clips.is_empty() {
            g.text("Copied text shows up here", cx + 6.0, TOP + 16.0, cw, 30.0, 13.0, MEDIUM, Align::Left, FAINT);
        }
        for (i, c) in a.clips.iter().take(4).enumerate() {
            let ry = TOP + 16.0 + i as f32 * 32.0;
            let act = Act::Clip(i);
            let (hv, pr) = self.fb(act);
            scaled(g, 1.0 - 0.04 * pr, cx + cw / 2.0, ry + 15.0, || {
                g.fill_rrect(cx, ry, cw, 30.0, 10.0, hex(0xFFFFFF, 0.05 + 0.07 * hv));
                let one: String = c.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(120).collect();
                g.text(&one, cx + 10.0, ry, cw - 38.0, 30.0, 12.5, REGULAR, Align::Left, hex(0xFFFFFF, 0.88));
                if a.copied.is_some_and(|(j, _)| j == i) {
                    g.icon(G_CHECK, cx + cw - 16.0, ry + 15.0, 11.0, GREEN);
                } else if hv > 0.01 {
                    faded(g, hv, || g.icon(G_COPY, cx + cw - 16.0, ry + 15.0, 11.0, DIM));
                }
            });
            self.hit([cx, ry, cw, 30.0], act);
        }
    }

    fn focus(&mut self, l: f32) {
        let (a, g) = (self.a, self.g);
        let now = now_ms();
        let f = &a.focus;
        let cfg = a.store.focus;
        let col = if matches!(f.phase, Phase::Short | Phase::Long) { GREEN } else { ORANGE };
        let (cx, cy, r) = (l + PAD + 58.0, TOP + 62.0, 56.0);
        g.stroke_circle(cx, cy, r, 9.0, hex(0xFFFFFF, 0.1));
        g.arc(cx, cy, r, 9.0, f.progress(now), col);
        let left = if f.active() { f.left(now) } else { cfg.focus_min as i64 * 60_000 };
        roll_text(a, g, "timer", &mmss(left), cx - 56.0, cy - 19.0, 112.0, 32.0, 26.0, SEMIBOLD, Align::Center, WHITE);
        let state = if f.running() { "remaining" } else if f.active() { "paused" } else { "ready" };
        g.text(state, cx - 50.0, cy + 12.0, 100.0, 18.0, 12.0, MEDIUM, Align::Center, DIM);

        let tx = l + PAD + 140.0;
        let title = match f.phase {
            Phase::Ready => "Focus",
            Phase::Focus => "Focusing",
            Phase::Short => "Short break",
            Phase::Long => "Long break",
        };
        g.text(title, tx, TOP + 2.0, 260.0, 28.0, 20.0, SEMIBOLD, Align::Left, WHITE);
        g.text(&format!("Round {} of {} · {} min focus", f.round.min(cfg.rounds), cfg.rounds, cfg.focus_min), tx, TOP + 30.0, 280.0, 20.0, 14.0, REGULAR, Align::Left, DIM);
        for i in 0..cfg.rounds {
            let done = i + 1 < f.round || (i + 1 == f.round && matches!(f.phase, Phase::Short | Phase::Long));
            let cur = i + 1 == f.round && f.phase == Phase::Focus;
            let dx = tx + 6.0 + i as f32 * 20.0;
            let dy = TOP + 64.0;
            if done {
                g.circle(dx, dy, 5.5, col);
            } else if cur {
                g.stroke_circle(dx, dy, 5.0, 1.6, col);
                g.arc(dx, dy, 5.0, 10.0, f.progress(now), col);
            } else {
                g.circle(dx, dy, 5.5, hex(0xFFFFFF, 0.16));
            }
        }
        let label = if !f.active() { "Start" } else if f.running() { "Pause" } else { "Resume" };
        self.pill([tx, TOP + 86.0, 124.0, 38.0], label, Act::FocusToggle, col, BLACK);
        if f.active() {
            self.round_button(tx + 160.0, TOP + 105.0, 18.0, Act::FocusSkip, |g| skip_glyph(g, tx + 160.0, TOP + 105.0, 18.0, 1.0, DIM));
        }
        self.round_button(tx + 204.0, TOP + 105.0, 18.0, Act::FocusReset, |g| g.icon(G_RESET, tx + 204.0, TOP + 105.0, 15.0, DIM));
    }

    fn water(&mut self, l: f32, w: f32) {
        let (a, g) = (self.a, self.g);
        let wt = &a.store.water;
        let now = now_ms();
        let today = wt.on(now);
        let frac = today as f32 / wt.goal_ml.max(1) as f32;
        let (cx, cy, r) = (l + PAD + 58.0, TOP + 70.0, 56.0);
        // The glass: liquid inside the ring, its surface two layered waves (like iOS's fill
        // gauges). The waves are tall while the level moves and calm as it settles; at rest
        // nothing animates, so it costs nothing.
        let shown = a.water_fill.value.max(0.0);
        let level = shown.min(1.0);
        let calm = (a.water_fill.vel.abs() * 0.35 + (a.water_fill.target - a.water_fill.value).abs() * 1.2).min(1.0);
        let amp = 1.4 + 6.0 * calm;
        let t = clock();
        let ir = r - 9.0;
        let colour = if frac >= 1.0 { GREEN } else { CYAN };
        g.circle(cx, cy, ir, hex(0xFFFFFF, 0.05));
        for (k, (alpha, phase, freq)) in [(0.35f32, 1.7f32, 0.075f32), (0.85, 0.0, 0.062)].iter().enumerate() {
            let surface = cy + ir - level * 2.0 * ir;
            // One physical pixel per column: no seams between them at any display scale.
            let step = 1.0 / a.scale.max(1.0);
            let mut x = cx - ir;
            while x < cx + ir {
                let dx = x + step / 2.0 - cx;
                let half = (ir * ir - dx * dx).max(0.0).sqrt();
                let (top, bottom) = (cy - half, cy + half);
                let wave = (dx * freq + t * (2.2 + k as f32 * 0.6) + phase).sin() * amp;
                let y = (surface + wave).max(top);
                if y < bottom && level > 0.001 {
                    g.fill_rect(x, y, step, bottom - y, with_alpha(colour, *alpha));
                }
                x += step;
            }
        }
        g.stroke_circle(cx, cy, r, 10.0, hex(0xFFFFFF, 0.1));
        g.arc(cx, cy, r, 10.0, level, colour);
        roll_text(a, g, "water", &format!("{}%", (frac * 100.0).round()), cx - 50.0, cy - 19.0, 100.0, 32.0, 24.0, SEMIBOLD, Align::Center, WHITE);
        g.text(&format!("{:.1} / {:.1} L", today as f32 / 1000.0, wt.goal_ml as f32 / 1000.0), cx - 50.0, cy + 12.0, 100.0, 18.0, 12.0, SEMIBOLD, Align::Center, hex(0xFFFFFF, 0.9));

        let bx = l + PAD + 146.0;
        g.text(if frac >= 1.0 { "Goal reached" } else { "This week" }, bx, TOP - 8.0, 160.0, 20.0, 12.5, SEMIBOLD, Align::Left, DIM);
        const DAYS: [&str; 7] = ["S", "M", "T", "W", "T", "F", "S"];
        for d in 0..7 {
            let t = now - (6 - d) * DAY_MS;
            let v = wt.on(t) as f32 / wt.goal_ml.max(1) as f32;
            let x = bx + d as f32 * 24.0;
            let (base, maxh) = (TOP + 110.0, 92.0);
            let bh = (v.min(1.0) * maxh).max(6.0);
            g.fill_rrect(x, base - maxh, 14.0, maxh, 7.0, hex(0xFFFFFF, 0.07));
            let c = if d == 6 { CYAN } else { with_alpha(CYAN, 0.5) };
            g.fill_rrect(x, base - bh, 14.0, bh, 7.0, if v >= 1.0 { GREEN } else { c });
            g.text(DAYS[local_at(t).dow as usize % 7], x - 4.0, base + 6.0, 22.0, 16.0, 11.5, MEDIUM, Align::Center, if d == 6 { WHITE } else { DIM });
        }
        let rx = l + w - PAD - 140.0;
        self.pill([rx, TOP, 140.0, 38.0], &format!("+ {} ml", wt.sip_ml), Act::Water(wt.sip_ml as i32), BLUE, WHITE);
        self.pill([rx, TOP + 48.0, 140.0, 38.0], &format!("Bottle · {} ml", wt.bottle_ml), Act::Water(wt.bottle_ml as i32), hex(0xFFFFFF, 0.1), WHITE);
        self.text_button([rx, TOP + 96.0, 140.0, 26.0], "Undo sip", Act::Water(-(wt.sip_ml as i32)));
    }

    /// A phone wants to send: what, from whom, and Decline / Always accept / Accept.
    fn incoming(&mut self, l: f32, w: f32) {
        let (a, g) = (self.a, self.g);
        let (x, cw) = (l + PAD, w - PAD * 2.0);
        if let Some(q) = &a.qs_incoming {
            // Quick Share: no "always accept" (senders can't be verified); the code must match the phone's.
            g.icon(G_PHONE, x + 12.0, TOP + 12.0, 18.0, BLUE);
            g.text(&format!("{} wants to send you", q.from), x + 32.0, TOP, cw - 32.0, 24.0, 15.0, SEMIBOLD, Align::Left, WHITE);
            let mut lines: Vec<String> = Vec::new();
            if let Some(t) = q.texts.first() {
                lines.push(format!("“{}”", t.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(90).collect::<String>()));
            }
            for (name, size) in q.files.iter().take(3) {
                lines.push(format!("{name}  ·  {}", fmt_size(*size)));
            }
            if q.files.len() > 3 {
                lines.push(format!("and {} more", q.files.len() - 3));
            }
            let n = lines.len().min(4);
            for (i, line) in lines.iter().take(4).enumerate() {
                g.text(line, x + 32.0, TOP + 28.0 + i as f32 * 19.0, cw - 32.0, 19.0, 13.0, REGULAR, Align::Left, DIM);
            }
            g.text(&format!("Code {}  ·  check it matches the phone", q.pin), x + 32.0, TOP + 28.0 + n as f32 * 19.0, cw - 32.0, 19.0, 13.0, SEMIBOLD, Align::Left, BLUE);
            let by = TOP + 42.0 + a.incoming_lines() as f32 * 19.0;
            let mut bx = x + cw;
            for (ok, label) in [(true, "Accept"), (false, "Decline")] {
                let bw = g.measure(label, 14.0, SEMIBOLD) + 32.0;
                bx -= bw;
                self.pill([bx, by, bw, 34.0], label, Act::QsDecide(ok), if ok { BLUE } else { hex(0xFFFFFF, 0.1) }, WHITE);
                bx -= 8.0;
            }
            return;
        }
        let Some((_, alias, _, files, text)) = &a.ls_incoming else {
            // An Android phone asks to pair (KDE Connect).
            let Some((_, name)) = &a.kde_pair else { return };
            g.icon(G_PHONE, x + 12.0, TOP + 12.0, 18.0, BLUE);
            g.text(&format!("Pair with {name}?"), x + 32.0, TOP, cw - 32.0, 24.0, 15.0, SEMIBOLD, Align::Left, WHITE);
            g.text("Clipboard syncs both ways, notifications, files", x + 32.0, TOP + 28.0, cw - 32.0, 19.0, 13.0, REGULAR, Align::Left, DIM);
            let by = TOP + 61.0;
            let mut bx = x + cw;
            for (ok, label) in [(true, "Pair"), (false, "Decline")] {
                let bw = g.measure(label, 14.0, SEMIBOLD) + 36.0;
                bx -= bw;
                self.pill([bx, by, bw, 34.0], label, Act::KdePair(ok), if ok { BLUE } else { hex(0xFFFFFF, 0.1) }, WHITE);
                bx -= 8.0;
            }
            return;
        };
        g.icon(G_PHONE, x + 12.0, TOP + 12.0, 18.0, BLUE);
        g.text(&format!("{alias} wants to send you"), x + 32.0, TOP, cw - 32.0, 24.0, 15.0, SEMIBOLD, Align::Left, WHITE);
        let mut lines: Vec<String> = Vec::new();
        if let Some(t) = text {
            lines.push(format!("“{}”", t.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(90).collect::<String>()));
        }
        for (name, size) in files.iter().take(3) {
            lines.push(format!("{name}  ·  {}", fmt_size(*size)));
        }
        if files.len() > 3 {
            lines.push(format!("and {} more", files.len() - 3));
        }
        for (i, line) in lines.iter().take(4).enumerate() {
            g.text(line, x + 32.0, TOP + 28.0 + i as f32 * 19.0, cw - 32.0, 19.0, 13.0, REGULAR, Align::Left, DIM);
        }
        // Decline · Always accept · Accept, right-aligned
        let by = TOP + 42.0 + a.incoming_lines() as f32 * 19.0;
        let mut bx = x + cw;
        for (d, label) in [(1u8, "Accept"), (2, "Always accept"), (0, "Decline")] {
            let bw = g.measure(label, 14.0, SEMIBOLD) + 32.0;
            bx -= bw;
            let fill = if d == 1 { BLUE } else { hex(0xFFFFFF, 0.1) };
            self.pill([bx, by, bw, 34.0], label, Act::LsDecide(d), fill, WHITE);
            bx -= 8.0;
        }
    }

    /// Quick Share picker: Android phones nearby, found while this page is open.
    fn send_to(&mut self, l: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let (x, cw) = (l + PAD, w - PAD * 2.0);
        g.text("Send with Quick Share", x, TOP - 4.0, cw - 70.0, 24.0, 15.0, SEMIBOLD, Align::Left, WHITE);
        self.text_button([x + cw - 64.0, TOP - 2.0, 64.0, 22.0], "Cancel", Act::Close);
        if a.qs_devices.is_empty() {
            // looking: three breathing dots, and what to do on the phone
            let t = clock();
            for i in 0..3 {
                let p = ((t * 3.0 - i as f32 * 0.35).sin() * 0.5 + 0.5).powf(2.0);
                g.circle(x + 6.0 + i as f32 * 12.0, TOP + 40.0, 3.4, hex(0xFFFFFF, 0.3 + 0.6 * p));
            }
            g.text("Looking for phones…", x + 46.0, TOP + 30.0, cw - 46.0, 20.0, 13.5, MEDIUM, Align::Left, DIM);
            g.text("On the phone: Quick Share → Receive (or visible to everyone). Same Wi-Fi, Bluetooth on.", x, TOP + 54.0, cw, h - TOP - 60.0, 11.5, REGULAR, Align::Left, FAINT);
            return;
        }
        for (i, d) in a.qs_devices.iter().take(4).enumerate() {
            let y = TOP + 28.0 + i as f32 * 44.0;
            let r = [x, y, cw, 38.0];
            let (hover, _) = self.fb(Act::QsSend(i as u8));
            g.fill_rrect(r[0], r[1], r[2], r[3], 12.0, hex(0xFFFFFF, 0.06 + 0.06 * hover));
            g.icon(G_PHONE, x + 20.0, y + 19.0, 16.0, BLUE);
            g.text(&d.name, x + 40.0, y, cw - 52.0, 38.0, 14.0, SEMIBOLD, Align::Left, WHITE);
            self.hit(r, Act::QsSend(i as u8));
        }
    }

    /// Running transfers: who, which way, progress, speed, and Cancel (Quick Share ones).
    fn transfers(&mut self, l: f32, w: f32) {
        let (a, g) = (self.a, self.g);
        let (x, cw) = (l + PAD, w - PAD * 2.0);
        g.text("Transfers", x, TOP - 4.0, cw - 70.0, 24.0, 15.0, SEMIBOLD, Align::Left, WHITE);
        self.text_button([x + cw - 64.0, TOP - 2.0, 64.0, 22.0], "Close", Act::Close);
        for (i, t) in a.xfers.iter().take(4).enumerate() {
            let y = TOP + 30.0 + i as f32 * 52.0;
            g.fill_rrect(x, y, cw, 46.0, 12.0, hex(0xFFFFFF, 0.06));
            g.icon(G_PHONE, x + 20.0, y + 23.0, 16.0, BLUE);
            let what = format!("{} {}", if t.out { "To" } else { "From" }, t.peer);
            let cancel = t.id != crate::app::LS_XFER;
            let tw = cw - if cancel { 128.0 } else { 52.0 };
            g.text(&what, x + 40.0, y + 5.0, tw, 20.0, 13.5, SEMIBOLD, Align::Left, WHITE);
            let frac = if t.total > 0 { (t.done as f32 / t.total as f32).clamp(0.0, 1.0) } else { 0.0 };
            g.fill_rrect(x + 40.0, y + 30.0, tw, 4.0, 2.0, hex(0xFFFFFF, 0.14));
            g.fill_rrect(x + 40.0, y + 30.0, tw * frac, 4.0, 2.0, BLUE);
            g.text(&format!("{} of {}", fmt_size(t.done), fmt_size(t.total)), x + 40.0, y + 5.0, tw, 20.0, 11.5, MEDIUM, Align::Right, DIM);
            if cancel {
                self.text_button([x + cw - 76.0, y + 12.0, 64.0, 22.0], "Cancel", Act::XferCancel(i as u8));
            }
        }
    }

    /// Camera mirror: a rounded live preview (mirrored, like a mirror) or why there isn't one.
    fn mirror(&mut self, l: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let (bh, bw) = (h - TOP - 16.0, (h - TOP - 16.0) * 16.0 / 9.0);
        let (bx, by) = (l + (w - bw) / 2.0, TOP);
        match (&a.cam_img, a.cam_err) {
            (_, Some(err)) => {
                g.fill_rrect(bx, by, bw, bh, 18.0, hex(0xFFFFFF, 0.05));
                g.icon(G_CAMERA, bx + bw / 2.0, by + bh / 2.0 - 16.0, 20.0, DIM);
                g.text(err, bx + 16.0, by + bh / 2.0, bw - 32.0, 40.0, 12.5, MEDIUM, Align::Center, DIM);
            }
            (Some(img), None) => g.image(img, bx, by, bw, bh, 18.0, 1.0),
            (None, None) => {
                g.fill_rrect(bx, by, bw, bh, 18.0, hex(0xFFFFFF, 0.05));
                let t = clock();
                for i in 0..3 {
                    let p = ((t * 3.0 - i as f32 * 0.35).sin() * 0.5 + 0.5).powf(2.0);
                    g.circle(bx + bw / 2.0 - 14.0 + i as f32 * 14.0, by + bh / 2.0, 3.6, hex(0xFFFFFF, 0.3 + 0.6 * p));
                }
            }
        }
    }

    /// Ask bar: one field, the answer typing itself out below. Tab switches to Translate.
    fn ask(&mut self, l: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let k = &a.ask;
        let (fx, fy, fw, fh) = (l + PAD, 14.0, w - PAD * 2.0, 44.0);
        let focused = a.edit.focused;
        let accent = if k.translate { CYAN } else { PURPLE };
        g.fill_rrect(fx, fy, fw, fh, 14.0, hex(0xFFFFFF, if focused { 0.12 } else { 0.08 }));
        if focused {
            g.stroke_rrect(fx, fy, fw, fh, 14.0, 1.3, with_alpha(accent, 0.85));
        }
        // The field's hit goes first so the chips drawn on top of it win their clicks.
        self.hit([fx, fy, fw, fh], Act::AskInput);
        sparkle(g, fx + 22.0, fy + fh / 2.0, 8.0, accent);
        // mode chip
        let chip = if k.translate { "Translate  ⇥" } else { "Ask  ⇥" };
        let cw = g.measure(chip, 11.5, SEMIBOLD) + 20.0;
        g.fill_rrect(fx + fw - cw - 9.0, fy + 9.0, cw, 26.0, 13.0, with_alpha(accent, 0.18));
        g.text(chip, fx + fw - cw - 9.0, fy + 9.0, cw, 26.0, 11.5, SEMIBOLD, Align::Center, accent);
        // Which AI answers: a chip you click to switch (only AIs with a key are offered).
        let have = a.providers_with_keys();
        let mut chips_w = cw;
        if !have.is_empty() {
            let p = crate::ask::Provider::from_index(k.provider);
            let label = if have.len() > 1 { format!("{}  ⇄", p.name()) } else { p.name().to_string() };
            let pw = g.measure(&label, 11.5, SEMIBOLD) + 20.0;
            let px = fx + fw - cw - 9.0 - pw - 6.0;
            let (hv, pr) = self.fb(Act::AskProvider);
            scaled(g, 1.0 - 0.06 * pr, px + pw / 2.0, fy + 22.0, || {
                g.fill_rrect(px, fy + 9.0, pw, 26.0, 13.0, hex(0xFFFFFF, 0.08 + 0.08 * hv));
                g.text(&label, px, fy + 9.0, pw, 26.0, 11.5, SEMIBOLD, Align::Center, WHITE);
            });
            if have.len() > 1 {
                self.hit([px, fy + 9.0, pw, 26.0], Act::AskProvider);
            }
            chips_w += pw + 6.0;
        }
        let tx = fx + 42.0;
        let avail = fw - 42.0 - chips_w - 18.0;
        if a.edit.text.is_empty() {
            let hint = if k.translate { "Type or paste text to translate" } else { "Ask anything — or 12*4=, 100usd to idr=" };
            g.text(hint, tx, fy, avail, fh, 14.5, REGULAR, Align::Left, FAINT);
            if focused {
                g.fill_rect(tx, fy + 11.0, 1.8, fh - 22.0, accent);
            }
        } else {
            let text: String = a.edit.text.iter().collect();
            let before: String = a.edit.text[..a.edit.cursor].iter().collect();
            let caret = g.measure(&before, 14.5, REGULAR);
            let shift = (caret - avail + 8.0).max(0.0);
            g.clip(tx, fy, avail, fh);
            if let (true, Some((s0, s1))) = (focused, a.edit.selection()) {
                let x0 = g.measure(&a.edit.text[..s0].iter().collect::<String>(), 14.5, REGULAR);
                let x1 = g.measure(&a.edit.text[..s1].iter().collect::<String>(), 14.5, REGULAR);
                g.fill_rrect(tx - shift + x0, fy + 9.0, (x1 - x0).max(2.0), fh - 18.0, 4.0, hex(0x0A84FF, 0.45));
            }
            g.text(&text, tx - shift, fy, avail + shift + 400.0, fh, 14.5, REGULAR, Align::Left, WHITE);
            if focused {
                g.fill_rect(tx - shift + caret, fy + 11.0, 1.8, fh - 22.0, accent);
            }
            // live answer for sums, like Spotlight
            if !k.translate && !text.ends_with('=') && crate::calc::looks_like_math(&text) {
                if let Ok(v) = crate::calc::eval(&text) {
                    let tw = g.measure(&text, 14.5, REGULAR);
                    g.text(&format!("= {}", crate::calc::fmt(v)), tx - shift + tw + 12.0, fy, 240.0, fh, 14.5, MEDIUM, Align::Left, DIM);
                }
            }
            g.unclip();
        }

        let ay = fy + fh + 14.0;
        if k.busy && k.answer.is_empty() {
            let t = clock();
            for i in 0..3 {
                let p = ((t * 3.0 - i as f32 * 0.35).sin() * 0.5 + 0.5).powf(2.0);
                g.circle(tx + 4.0 + i as f32 * 14.0, ay + 10.0 - 3.0 * p, 3.6, with_alpha(accent, 0.35 + 0.65 * p));
            }
            return;
        }
        if k.answer.is_empty() {
            return;
        }
        let bottom = h - 8.0;
        if k.math {
            g.text(&k.answer, fx + 6.0, ay, fw - 12.0, 44.0, 30.0, BOLD, Align::Left, WHITE);
        } else {
            let shown: String = k.answer.chars().take(k.shown as usize).collect();
            let color = if k.err { ORANGE } else { WHITE };
            g.clip(fx, ay - 2.0, fw, (bottom - 30.0 - ay).max(0.0) + 2.0);
            if k.translate && !k.err {
                let cw = (fw - 24.0) / 2.0;
                g.text_wrapped(&k.query, fx + 4.0, ay - k.scroll, cw, 14.0, REGULAR, DIM, true);
                g.fill_rect(fx + cw + 11.0, ay, 1.0, (bottom - 34.0 - ay).max(0.0), hex(0xFFFFFF, 0.12));
                g.text_wrapped(&shown, fx + cw + 24.0, ay - k.scroll, cw, 14.0, REGULAR, color, true);
            } else {
                g.text_wrapped(&shown, fx + 4.0, ay - k.scroll, fw - 8.0, 14.0, REGULAR, color, true);
            }
            g.unclip();
        }
        if !k.busy && !k.err {
            let copied = now_ms() - k.copied_at < 1200;
            self.text_button([fx + fw - 70.0, bottom - 26.0, 70.0, 22.0], if copied { "Copied ✓" } else { "Copy" }, Act::AskCopy);
        }
    }

    fn todo(&mut self, l: f32, w: f32) {
        let (a, g) = (self.a, self.g);
        let now = now_ms();
        let (fx, fy, fw, fh) = (l + PAD, TOP - 6.0, w - PAD * 2.0, 40.0);
        let focused = a.edit.focused;
        let hv = a.hov(Act::TodoInput);
        g.fill_rrect(fx, fy, fw, fh, 13.0, hex(0xFFFFFF, if focused { 0.13 } else { 0.08 + 0.04 * hv }));
        if focused {
            g.stroke_rrect(fx, fy, fw, fh, 13.0, 1.3, with_alpha(ORANGE, 0.85));
        }
        g.icon(G_ADD, fx + 20.0, fy + fh / 2.0, 12.0, DIM);
        let tx = fx + 40.0;
        let avail = fw - 54.0;
        if a.edit.text.is_empty() && !focused {
            g.text("Add a task — try “Call Sam @ 18:30” or “tea in 20m”", tx, fy, avail, fh, 14.0, REGULAR, Align::Left, FAINT);
        } else {
            let text: String = a.edit.text.iter().collect();
            let before: String = a.edit.text[..a.edit.cursor].iter().collect();
            let caret = g.measure(&before, 14.0, REGULAR);
            let shift = (caret - avail + 8.0).max(0.0);
            g.clip(tx, fy, avail, fh);
            if let (true, Some((s0, s1))) = (focused, a.edit.selection()) {
                let x0 = g.measure(&a.edit.text[..s0].iter().collect::<String>(), 14.0, REGULAR);
                let x1 = g.measure(&a.edit.text[..s1].iter().collect::<String>(), 14.0, REGULAR);
                g.fill_rrect(tx - shift + x0, fy + 9.0, (x1 - x0).max(2.0), fh - 18.0, 4.0, hex(0x0A84FF, 0.45));
            }
            g.text(&text, tx - shift, fy, avail + shift + 400.0, fh, 14.0, REGULAR, Align::Left, WHITE);
            if focused {
                g.fill_rect(tx - shift + caret, fy + 10.0, 1.8, fh - 20.0, ORANGE);
            }
            g.unclip();
        }
        self.hit([fx, fy, fw, fh], Act::TodoInput);

        let todos = &a.store.todos;
        let evs = a.upcoming_events(now);
        if todos.is_empty() && evs.is_empty() {
            g.icon(G_CHECK, l + w / 2.0, TOP + 92.0, 20.0, FAINT);
            g.text("Nothing to do. Enjoy it.", l, TOP + 108.0, w, 24.0, 14.0, MEDIUM, Align::Center, FAINT);
            return;
        }
        let mut order: Vec<usize> = (0..todos.len()).collect();
        order.sort_by_key(|&i| (todos[i].done, todos[i].due.unwrap_or(i64::MAX), i));
        // Calendar events first (they have fixed times), then tasks.
        let total = evs.len() + order.len();
        let start = a.todo_scroll.min(total.saturating_sub(TODO_ROWS));
        for (row, slot) in (start..total).take(TODO_ROWS).enumerate() {
            let ry = TOP + 44.0 + row as f32 * 36.0;
            if let Some(e) = evs.get(slot) {
                let x = l + PAD;
                g.fill_rrect(x + 9.0, ry + 8.0, 4.0, 20.0, 2.0, BLUE);
                let live = !e.all_day && e.start <= now && now < e.end;
                let st = local_at(e.start);
                let day = if local_at(now).key() == st.key() { String::new() } else { format!("{} ", ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][st.dow as usize % 7]) };
                let when = if live {
                    "Now".to_string()
                } else if e.all_day {
                    format!("{day}All day")
                } else {
                    format!("{day}{}–{}", st.hhmm(), local_at(e.end).hhmm())
                };
                let join_w = if e.join.is_some() { 64.0 } else { 0.0 };
                g.text(&e.title, x + 32.0, ry, w - PAD * 2.0 - 32.0 - 128.0 - join_w, 36.0, 14.0, REGULAR, Align::Left, WHITE);
                g.text(&when, l + w - PAD - 128.0, ry, 128.0, 36.0, 12.5, MEDIUM, Align::Right, if live { GREEN } else { DIM });
                if e.join.is_some() {
                    let act = Act::Join(slot);
                    let (hv, pr) = self.fb(act);
                    let (bx, by) = (l + w - PAD - 128.0 - join_w, ry + 7.0);
                    scaled(g, 1.0 - 0.08 * pr, bx + 28.0, by + 11.0, || {
                        g.fill_rrect(bx, by, 56.0, 22.0, 11.0, with_alpha(if live { GREEN } else { BLUE }, 0.85 + 0.15 * hv));
                        g.text("Join", bx, by, 56.0, 22.0, 12.0, SEMIBOLD, Align::Center, WHITE);
                    });
                    self.hit([bx, by, 56.0, 22.0], act);
                }
                continue;
            }
            let i = order[slot - evs.len()];
            let t = &todos[i];
            let row_hot = a.mouse.1 >= ry && a.mouse.1 < ry + 36.0 && a.mouse.0 >= l && a.mouse.0 < l + w;
            if row_hot {
                g.fill_rrect(l + PAD - 8.0, ry + 2.0, w - PAD * 2.0 + 16.0, 32.0, 10.0, hex(0xFFFFFF, 0.05));
            }
            let (ccx, ccy) = (l + PAD + 12.0, ry + 18.0);
            let check = Act::TodoCheck(i);
            let (chv, cpr) = self.fb(check);
            scaled(g, 1.0 - 0.2 * cpr, ccx, ccy, || {
                if t.done {
                    g.circle(ccx, ccy, 9.0, GREEN);
                    g.icon(G_CHECK, ccx, ccy + 0.5, 9.0, BLACK);
                } else {
                    g.stroke_circle(ccx, ccy, 8.5, 1.7, mix(DIM, WHITE, chv));
                }
            });
            self.hit([l + PAD - 6.0, ry, 36.0, 36.0], check);
            let due_txt = t.due.map(|d| {
                let dl = local_at(d);
                if local_at(now).key() == dl.key() { dl.hhmm() } else { format!("{} {}", ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][dl.dow as usize % 7], dl.hhmm()) }
            });
            let right = if row_hot { 44.0 } else { PAD };
            let due_w = if due_txt.is_some() { 76.0 } else { 0.0 };
            let txw = w - PAD - 36.0 - right - due_w - 8.0;
            let tx = l + PAD + 32.0;
            g.text(&t.text, tx, ry, txw, 36.0, 14.0, REGULAR, Align::Left, if t.done { FAINT } else { WHITE });
            if t.done {
                let sw = g.measure(&t.text, 14.0, REGULAR).min(txw);
                g.line(tx, ry + 18.5, tx + sw, ry + 18.5, 1.3, FAINT);
            }
            if let Some(d) = due_txt {
                let overdue = !t.done && t.due.is_some_and(|x| x < now);
                g.text(&d, l + w - right - due_w, ry, due_w, 36.0, 12.5, MEDIUM, Align::Right, if overdue { RED } else { DIM });
            }
            if row_hot {
                let del = Act::TodoDelete(i);
                let dx = l + w - PAD - 12.0;
                let c = mix(DIM, WHITE, a.hov(del));
                self.round_button(dx, ry + 18.0, 13.0, del, |g| g.icon(G_CLOSE, dx, ry + 18.0, 10.0, c));
            }
        }
        if order.len() > TODO_ROWS {
            let more = order.len() - TODO_ROWS - start;
            if more > 0 {
                g.text(&format!("{more} more ↓"), l, TOP + 44.0 + 4.0 * 36.0 - 2.0, w - PAD, 12.0, 10.5, MEDIUM, Align::Right, FAINT);
            }
        }
    }
}

// ---------------- extra glyphs ----------------

const G_CALENDAR: char = '\u{E787}';
const G_MOON: char = '\u{E708}';
const G_GEAR: char = '\u{E713}';
const G_CAMERA: char = '\u{E722}';
const G_PHONE: char = '\u{E8EA}';
const G_MIC: char = '\u{E720}';
const TEAL: Rgba = hex(0x40C8E0, 1.0);
const PURPLE: Rgba = hex(0xBF5AF2, 1.0);

fn tiles_icon(g: &Gfx, cx: f32, cy: f32, c: Rgba) {
    for (dx, dy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
        g.fill_rrect(cx + dx * 3.6 - 2.9, cy + dy * 3.6 - 2.9, 5.8, 5.8, 1.6, c);
    }
}

/// Moon disc with the lit part for a cycle fraction (0 new, 0.5 full).
/// Four-point sparkle (the Ask glyph).
fn sparkle(g: &Gfx, cx: f32, cy: f32, r: f32, c: Rgba) {
    let k = r * 0.28;
    let pts = [(cx, cy - r), (cx + k, cy - k), (cx + r, cy), (cx + k, cy + k), (cx, cy + r), (cx - k, cy + k), (cx - r, cy), (cx - k, cy - k)];
    fill_poly(g, &pts, 0.0, c);
    let s = r * 0.42;
    let (sx, sy) = (cx + r * 0.95, cy - r * 0.85);
    let pts = [(sx, sy - s), (sx + s * 0.28, sy - s * 0.28), (sx + s, sy), (sx + s * 0.28, sy + s * 0.28), (sx, sy + s), (sx - s * 0.28, sy + s * 0.28), (sx - s, sy), (sx - s * 0.28, sy - s * 0.28)];
    fill_poly(g, &pts, 0.0, c);
}

/// Drawn weather symbols (no icon font has a full set): sun, moon, cloud, rain, snow, storm, fog.
fn weather_icon(g: &Gfx, cx: f32, cy: f32, s: f32, sky: crate::weather::Sky, night: bool) {
    use crate::weather::Sky;
    let sun = |x: f32, y: f32, r: f32| {
        if night {
            moon_glyph(g, x, y, r, 5.0, hex(0xF5F0E1, 1.0));
        } else {
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::FRAC_PI_4;
                g.line(x + a.cos() * r * 1.35, y + a.sin() * r * 1.35, x + a.cos() * r * 1.75, y + a.sin() * r * 1.75, r * 0.18, hex(0xFFD60A, 1.0));
            }
            g.circle(x, y, r, hex(0xFFD60A, 1.0));
        }
    };
    let cloud = |x: f32, y: f32, k: f32, c: Rgba| {
        g.circle(x - 0.45 * k, y + 0.12 * k, 0.32 * k, c);
        g.circle(x + 0.05 * k, y - 0.12 * k, 0.42 * k, c);
        g.circle(x + 0.5 * k, y + 0.1 * k, 0.3 * k, c);
        g.fill_rrect(x - 0.75 * k, y + 0.05 * k, 1.5 * k, 0.38 * k, 0.19 * k, c);
    };
    let light = hex(0xF2F4F7, 1.0);
    match sky {
        Sky::Clear => sun(cx, cy, s * 0.42),
        Sky::PartCloud => {
            sun(cx - s * 0.25, cy - s * 0.22, s * 0.32);
            cloud(cx + s * 0.1, cy + s * 0.12, s * 0.8, light);
        }
        Sky::Cloud => cloud(cx, cy, s, light),
        Sky::Fog => {
            for i in 0..3 {
                let y = cy - s * 0.3 + i as f32 * s * 0.3;
                g.line(cx - s * 0.6, y, cx + s * 0.6 - i as f32 * s * 0.15, y, s * 0.11, light);
            }
        }
        Sky::Rain | Sky::Snow | Sky::Thunder => {
            cloud(cx, cy - s * 0.18, s, light);
            for i in 0..3 {
                let x = cx - s * 0.4 + i as f32 * s * 0.4;
                match sky {
                    Sky::Rain => g.line(x + s * 0.08, cy + s * 0.32, x - s * 0.04, cy + s * 0.58, s * 0.09, hex(0x64D2FF, 1.0)),
                    Sky::Snow => g.circle(x, cy + s * 0.48, s * 0.07, WHITE),
                    _ => {}
                }
            }
            if sky == Sky::Thunder {
                let pts = [(cx + s * 0.05, cy + s * 0.18), (cx - s * 0.18, cy + s * 0.5), (cx, cy + s * 0.5), (cx - s * 0.1, cy + s * 0.78), (cx + s * 0.22, cy + s * 0.4), (cx + s * 0.03, cy + s * 0.4)];
                fill_poly(g, &pts, 0.0, hex(0xFFD60A, 1.0));
            }
        }
    }
}

pub fn moon_glyph(g: &Gfx, cx: f32, cy: f32, r: f32, age: f64, lit: Rgba) {
    use windows::Win32::Graphics::Direct2D::Common::*;
    use windows::Win32::Graphics::Direct2D::*;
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

/// Companion eyes: open (blinking), dozing (closed lids), or waving (happy arcs).
fn eyes(a: &App, g: &Gfx, cx: f32, cy: f32) {
    use crate::face::*;
    let p: [f32; N] = std::array::from_fn(|i| a.face[i].value);
    let t = (now_ms() % 600_000) as f32 / 1000.0;
    let blink = a.blink.value.clamp(0.0, 1.0);
    let gap = 13.0;
    // Laughing hops; gaze moves the whole face a little, like a real head turning.
    let hop = -(t * 9.0).sin().abs() * 2.6 * p[BOUNCE].clamp(0.0, 1.0);
    let cy = cy + hop + p[GY] * 2.2;
    let arc = |x: f32, y: f32, r: f32, lift: f32, width: f32, c: Rgba| {
        if let Some(geo) = g.geometry(|s| unsafe {
            use windows::Win32::Graphics::Direct2D::Common::*;
            use windows::Win32::Graphics::Direct2D::*;
            s.BeginFigure(v2(x - r, y), D2D1_FIGURE_BEGIN_HOLLOW);
            s.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT { point1: v2(x, y - lift), point2: v2(x + r, y) });
            s.EndFigure(D2D1_FIGURE_END_OPEN);
        }) {
            g.stroke_geom(&geo, width, c);
        }
    };
    for side in [-1.0f32, 1.0] {
        let x = cx + side * gap + p[GX] * 5.5;
        let size = 1.0 + p[ASYM] * side * 0.24;
        let wink = if side > 0.0 { p[WINK].clamp(0.0, 1.0) } else { 0.0 };
        let arcs = p[SMILE].max(wink).clamp(0.0, 1.0);
        let special = (p[HEART].max(0.0) + p[STAR].max(0.0) + p[SPIN].max(0.0)).clamp(0.0, 1.0);
        let base = ((1.0 - arcs) * (1.0 - special)).clamp(0.0, 1.0);
        if base > 0.01 {
            // The eye squashes into the arc (and shrinks into hearts/stars) while it fades,
            // so the change reads as one shape morphing, not two crossfading.
            let w = 7.2 * p[WIDTH].max(0.3) * size * (1.0 - 0.35 * special);
            let h = (11.0 * p[OPEN].max(0.0) * size * (1.0 - blink) * (1.0 - 0.75 * arcs) * (1.0 - 0.5 * special)).max(2.2);
            faded(g, base, || {
                g.fill_rrect(x - w / 2.0, cy - h / 2.0, w, h, (w / 2.0).min(h / 2.0), WHITE);
                // A lid cut at an angle: grumpy = inner corners down, sad/sleepy = outer corners down.
                let tilt = p[TILT];
                if tilt.abs() > 0.03 {
                    let drop = h * 0.62 * tilt.abs().min(1.0) + 1.5;
                    let top = cy - h / 2.0 - 1.0;
                    let (lx, rx) = (x - w / 2.0 - 1.5, x + w / 2.0 + 1.5);
                    let inner_right = side < 0.0;
                    let (yl, yr) = if (tilt > 0.0) == inner_right { (top, top + drop) } else { (top + drop, top) };
                    fill_poly(g, &[(lx, top - 4.0), (rx, top - 4.0), (rx, yr), (lx, yl)], 0.0, BLACK);
                }
            });
        }
        if arcs > 0.01 {
            // Happy ^ — the arc rises as the eye squashes into it.
            faded(g, arcs, || arc(x, cy + 2.0, 5.0 * size, 3.0 + 5.0 * arcs, 2.4, WHITE));
        }
        if p[HEART] > 0.01 {
            let k = p[HEART].clamp(0.0, 1.2);
            faded(g, k.min(1.0), || heart(g, x, cy + 0.5, 6.2 * (0.45 + 0.55 * k), hex(0xFF375F, 1.0)));
        }
        if p[STAR] > 0.01 {
            let k = p[STAR].clamp(0.0, 1.2);
            let spin = (t * 2.2 + side).sin() * 0.25;
            let r = 6.4 * (0.45 + 0.55 * k);
            let pts: Vec<(f32, f32)> = (0..10)
                .map(|i| {
                    let ang = -std::f32::consts::FRAC_PI_2 + spin + i as f32 * std::f32::consts::PI / 5.0;
                    let rr = if i % 2 == 0 { r } else { r * 0.45 };
                    (x + ang.cos() * rr, cy + ang.sin() * rr)
                })
                .collect();
            faded(g, k.min(1.0), || fill_poly(g, &pts, 0.0, hex(0xFFD60A, 1.0)));
        }
        if p[SPIN] > 0.01 {
            let k = p[SPIN].clamp(0.0, 1.0);
            let ang = t * 8.0 * side;
            faded(g, k, || {
                g.stroke_circle(x, cy, 4.6, 1.5, WHITE);
                g.circle(x + ang.cos() * 2.3, cy + ang.sin() * 2.3, 1.7, WHITE);
            });
        }
        if p[BLUSH] > 0.01 {
            g.circle(cx + side * (gap + 6.5), cy + 5.5, 3.2, hex(0xFF6B8A, 0.5 * p[BLUSH].clamp(0.0, 1.0)));
        }
    }
    let mx = cx + p[GX] * 3.0;
    if p[MOUTH_O] > 0.01 {
        let k = p[MOUTH_O].clamp(0.0, 1.2);
        faded(g, k.min(1.0), || g.stroke_circle(mx, cy + 9.0, 1.0 + 1.8 * k, 1.5, WHITE));
    }
    if p[MOUTH_SMILE] > 0.01 {
        let k = p[MOUTH_SMILE].clamp(0.0, 1.2);
        faded(g, k.min(1.0), || arc(mx, cy + 7.5, 4.0 + 1.0 * k, -(2.5 + 3.0 * k), 1.8, WHITE));
    }
    if p[TEAR] > 0.01 {
        let k = p[TEAR].clamp(0.0, 1.0);
        let fall = (t * 0.7).fract();
        faded(g, k * (1.0 - fall * 0.6), || drop_icon(g, cx - gap - 2.5 + p[GX] * 5.5, cy + 6.0 + 5.0 * fall, 2.2, CYAN));
    }
    // Dozing: a "z" drifts up and fades.
    if a.companion_state().0 >= 2 {
        let z = a.zfloat.value.clamp(0.0, 1.0);
        faded(g, (1.0 - z) * 0.9, || g.text("z", cx + gap + 7.0 + 4.0 * z, cy - 8.0 - 8.0 * z, 14.0, 14.0, 9.0 + 3.0 * z, BOLD, Align::Left, WHITE));
    }
}

fn heart(g: &Gfx, cx: f32, cy: f32, s: f32, c: Rgba) {
    if let Some(geo) = g.geometry(|p| unsafe {
        use windows::Win32::Graphics::Direct2D::Common::*;
        p.BeginFigure(v2(cx, cy + s * 0.9), D2D1_FIGURE_BEGIN_FILLED);
        p.AddBezier(&D2D1_BEZIER_SEGMENT { point1: v2(cx - s * 1.3, cy), point2: v2(cx - s * 0.9, cy - s * 1.1), point3: v2(cx, cy - s * 0.35) });
        p.AddBezier(&D2D1_BEZIER_SEGMENT { point1: v2(cx + s * 0.9, cy - s * 1.1), point2: v2(cx + s * 1.3, cy), point3: v2(cx, cy + s * 0.9) });
        p.EndFigure(D2D1_FIGURE_END_CLOSED);
    }) {
        g.fill_geom(&geo, c);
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

/// "+3 h 15 min", "−5 h", "Same time" from a difference in minutes.
fn offset_text(mins: i64) -> String {
    if mins == 0 {
        return "Same time".into();
    }
    let sign = if mins > 0 { "+" } else { "−" };
    let (h, m) = (mins.abs() / 60, mins.abs() % 60);
    match (h, m) {
        (0, m) => format!("{sign}{m} min"),
        (h, 0) => format!("{sign}{h} h"),
        (h, m) => format!("{sign}{h} h {m} min"),
    }
}

fn countdown_text(ms: i64) -> String {
    let m = (ms / 60_000).max(0);
    if m >= 60 { format!("in {} h {} min", m / 60, m % 60) } else { format!("in {m} min") }
}

impl Ui<'_> {
    // ---------------- Today ----------------

    fn today(&mut self, l: f32, w: f32) {
        let (a, g) = (self.a, self.g);
        let now = now_ms();
        let today = local_at(now);
        // Month calendar (Monday first): ‹ › flip months, a day shows its agenda below.
        const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
        let (wx, ww) = (l + PAD, 214.0);
        g.fill_rrect(wx - 6.0, TOP - 12.0, ww, 214.0, 18.0, hex(0xFFFFFF, 0.06));
        let (cy_, cm) = a.cal_month();
        let title = if cy_ == today.year as i64 { MONTHS[(cm - 1) as usize].to_string() } else { format!("{} {cy_}", MONTHS[(cm - 1) as usize]) };
        g.text(&title, wx + 8.0, TOP - 8.0, ww - 70.0, 24.0, 15.0, SEMIBOLD, Align::Left, if a.cal_offset == 0 { WHITE } else { ORANGE });
        for (d, cx, glyph) in [(-1i8, wx + ww - 52.0, '\u{E76B}'), (1, wx + ww - 24.0, '\u{E76C}')] {
            let c = mix(DIM, WHITE, a.hov(Act::CalMonth(d)));
            self.round_button(cx, TOP + 4.0, 12.0, Act::CalMonth(d), |g| g.icon(glyph, cx, TOP + 4.0, 10.0, c));
        }
        if a.cal_offset != 0 {
            self.text_button([wx + ww - 116.0, TOP - 6.0, 50.0, 20.0], "Today", Act::CalMonth(0));
        }
        const L: [&str; 7] = ["M", "T", "W", "T", "F", "S", "S"];
        for (d, s) in L.iter().enumerate() {
            g.text(s, wx + 8.0 + d as f32 * 28.0, TOP + 18.0, 22.0, 14.0, 10.5, MEDIUM, Align::Center, FAINT);
        }
        let (lead, len) = crate::store::month_grid(cy_, cm);
        let key = |d: i64| crate::store::fmt_date(cy_, cm, d);
        let sel = a.cal_sel.filter(|s| s.0 == cy_ && s.1 == cm).map(|s| s.2);
        for d in 1..=len {
            let cell = lead + d - 1;
            let (col, row) = ((cell % 7) as f32, (cell / 7) as f32);
            let x = wx + 8.0 + col * 28.0;
            let y = TOP + 34.0 + row * 21.0;
            let k = key(d);
            let is_today = k == today.key();
            let picked = sel == Some(d);
            let act = Act::CalDay(d as u8);
            let hv = a.hov(act);
            if is_today {
                g.circle(x + 11.0, y + 9.0, 10.0, ORANGE);
            } else if picked {
                g.circle(x + 11.0, y + 9.0, 10.0, hex(0xFFFFFF, 0.22));
            } else if hv > 0.01 {
                g.circle(x + 11.0, y + 9.0, 10.0, hex(0xFFFFFF, 0.1 * hv));
            }
            let weekend = col >= 5.0;
            g.text(&d.to_string(), x, y, 22.0, 18.0, 12.0, if is_today { BOLD } else { MEDIUM }, Align::Center, if is_today { BLACK } else if weekend { DIM } else { WHITE });
            let busy = a.events.iter().any(|e| local_at(e.start).key() == k) || a.store.todos.iter().any(|t| !t.done && t.due.is_some_and(|dd| local_at(dd).key() == k));
            if busy {
                g.circle(x + 11.0, y + 19.0, 1.6, if is_today { ORANGE } else { DIM });
            }
            self.hit([x - 2.0, y - 2.0, 26.0, 21.0], act);
        }
        // Agenda of the picked day (today by default).
        let (ay, am, ad) = a.cal_sel.unwrap_or((today.year as i64, today.month as i64, today.day as i64));
        let ak = crate::store::fmt_date(ay, am, ad);
        let mut lines: Vec<(String, Rgba)> = a
            .events
            .iter()
            .filter(|e| local_at(e.start).key() == ak)
            .map(|e| (if e.all_day { e.title.clone() } else { format!("{}  {}", local_at(e.start).hhmm(), e.title) }, WHITE))
            .chain(a.store.todos.iter().filter(|t| !t.done && t.due.is_some_and(|d| local_at(d).key() == ak)).map(|t| (format!("○  {}", t.text), DIM)))
            .collect();
        if lines.is_empty() {
            let open = a.store.todos.iter().filter(|t| !t.done).count();
            lines.push((if ak == today.key() && open > 0 { format!("Nothing timed today · {open} open tasks") } else { "Nothing scheduled".into() }, FAINT));
        }
        let ay0 = TOP + 34.0 + 6.0 * 21.0 + 2.0;
        for (i, (s, c)) in lines.iter().take(2).enumerate() {
            g.text(s, wx + 8.0, ay0 + i as f32 * 17.0, ww - 20.0, 17.0, 11.5, MEDIUM, Align::Left, *c);
        }
        if let Some((i, at)) = a.next_prayer(now) {
            if lines.len() < 2 {
                g.text(&format!("{} {}", crate::prayer::NAMES[i], countdown_text(at - now)), wx + 8.0, ay0 + 17.0, ww - 20.0, 17.0, 11.5, MEDIUM, Align::Left, TEAL);
            }
        }

        // Notifications
        let nx = wx + ww + 18.0;
        let nw = l + w - PAD - nx;
        g.text("Notifications", nx, TOP - 8.0, 160.0, 20.0, 12.5, SEMIBOLD, Align::Left, DIM);
        if !a.store.settings.notifications {
            g.text("Turned off in Settings", nx, TOP + 20.0, nw, 24.0, 13.0, MEDIUM, Align::Left, FAINT);
            return;
        }
        let notes: Vec<&crate::notify::Note> = a.visible_notes().collect();
        if !notes.is_empty() {
            self.text_button([nx + nw - 56.0, TOP - 8.0, 56.0, 20.0], "Clear", Act::NotesClear);
        }
        if notes.is_empty() {
            g.icon(G_CHECK, nx + nw / 2.0, TOP + 66.0, 18.0, FAINT);
            g.text("You're all caught up", nx, TOP + 82.0, nw, 22.0, 13.5, MEDIUM, Align::Center, FAINT);
            return;
        }
        // Grouped by app, newest first: one row per app with "+N" for the rest (iOS stacks).
        let mut groups: Vec<(&crate::notify::Note, usize)> = Vec::new();
        for n in &notes {
            match groups.iter_mut().find(|(g0, _)| g0.app == n.app) {
                Some(g0) => g0.1 += 1,
                None => groups.push((n, 1)),
            }
        }
        for (i, (n, count)) in groups.iter().take(4).enumerate() {
            let y = TOP + 18.0 + i as f32 * 48.0;
            let act = Act::Note(n.id);
            let (hv, pr) = self.fb(act);
            // A stack: the cards behind peek out under the top one.
            if *count > 1 {
                g.fill_rrect(nx + 8.0, y + 6.0, nw - 16.0, 40.0, 12.0, hex(0xFFFFFF, 0.035));
            }
            g.fill_rrect(nx, y, nw, 40.0, 12.0, hex(0xFFFFFF, 0.06 + 0.06 * hv - 0.03 * pr));
            if !n.aumid.is_empty() {
                self.hit([nx, y, nw, 40.0], act);
            }
            // Dismiss (×) appears on hover; it hides this app's notifications.
            let dact = Act::NoteDismiss(n.id);
            let dh = a.hov(dact).max(hv);
            if dh > 0.02 {
                let (dx, dy) = (nx + nw - 12.0, y + 6.0);
                g.circle(dx, dy, 9.0, hex(0x3A3A3C, dh));
                g.icon('\u{E711}', dx, dy, 7.5, with_alpha(WHITE, dh));
                self.hit([dx - 11.0, dy - 11.0, 22.0, 22.0], dact);
            }
            if *count > 1 {
            }
            match a.note_icons.get(&n.id) {
                Some(img) => g.image(img, nx + 8.0, y + 8.0, 24.0, 24.0, 6.0, 1.0),
                None => {
                    g.circle(nx + 20.0, y + 20.0, 12.0, hex(0xFFFFFF, 0.14));
                    let ini: String = n.app.chars().take(1).collect();
                    g.text(&ini, nx + 8.0, y + 8.0, 24.0, 24.0, 12.0, BOLD, Align::Center, WHITE);
                }
            }
            let tx = nx + 40.0;
            let tw = nw - 40.0 - 44.0;
            let head = if n.title.is_empty() { n.app.clone() } else { n.title.clone() };
            g.text(&head, tx, y + 3.0, tw, 18.0, 13.0, SEMIBOLD, Align::Left, WHITE);
            let body = if n.body.is_empty() { n.app.clone() } else { n.body.clone() };
            g.text(&body, tx, y + 20.0, tw, 17.0, 12.0, REGULAR, Align::Left, DIM);
            // Time on top; "+N more" from this app under it, in the same column (never over the text).
            if *count > 1 {
                g.text(&crate::notify::ago(n.at_ms, now), nx + nw - 44.0, y + 3.0, 36.0, 18.0, 11.5, MEDIUM, Align::Right, FAINT);
                g.text(&format!("+{}", count - 1), nx + nw - 44.0, y + 20.0, 36.0, 17.0, 10.5, SEMIBOLD, Align::Right, DIM);
            } else {
                g.text(&crate::notify::ago(n.at_ms, now), nx + nw - 44.0, y, 36.0, 40.0, 11.5, MEDIUM, Align::Right, FAINT);
            }
        }
    }

    // ---------------- Widgets ----------------

    fn widgets(&mut self, l: f32, w: f32) {
        let a = self.a;
        let cw = (w - PAD * 2.0 - 14.0) / 2.0;
        for (i, kind) in a.store.widgets.slots.iter().enumerate() {
            let x = l + PAD + i as f32 * (cw + 14.0);
            self.widget(*kind, x, TOP - 6.0, cw, 150.0);
        }
    }

    fn widget(&mut self, kind: crate::store::Widget, x: f32, y: f32, w: f32, h: f32) {
        use crate::store::Widget;
        let (a, g) = (self.a, self.g);
        let now = now_ms();
        let tap = match kind {
            Widget::Water => Some(Act::Water(a.store.water.sip_ml as i32)),
            Widget::Focus => Some(Act::FocusToggle),
            _ => None,
        };
        let (hv, pr) = tap.map(|t| self.fb(t)).unwrap_or((0.0, 0.0));
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        let old = g.push_xf(1.0 - 0.04 * pr, cx, cy, 0.0, 0.0);
        g.fill_rrect(x, y, w, h, 22.0, hex(0xFFFFFF, 0.07 + 0.04 * hv));
        g.text(kind.label(), x + 18.0, y + 12.0, w - 36.0, 18.0, 12.0, SEMIBOLD, Align::Left, DIM);
        match kind {
            Widget::Week => {
                let today = local_at(now);
                let monday = now - ((today.dow as i64 + 6) % 7) * DAY_MS;
                const L: [&str; 7] = ["M", "T", "W", "T", "F", "S", "S"];
                let step = (w - 36.0) / 7.0;
                for d in 0..7 {
                    let dl = local_at(monday + d * DAY_MS);
                    let dx = x + 18.0 + d as f32 * step;
                    let it = dl.key() == today.key();
                    g.text(L[d as usize], dx, y + 44.0, step, 16.0, 11.0, MEDIUM, Align::Center, DIM);
                    if it {
                        g.circle(dx + step / 2.0, y + 82.0, 14.0, ORANGE);
                    }
                    g.text(&dl.day.to_string(), dx, y + 72.0, step, 20.0, 14.0, if it { BOLD } else { MEDIUM }, Align::Center, if it { BLACK } else { WHITE });
                }
                let open = a.store.todos.iter().filter(|t| !t.done).count();
                g.text(&if open == 0 { "No open tasks".to_string() } else { format!("{open} open task{}", if open == 1 { "" } else { "s" }) }, x + 18.0, y + h - 32.0, w - 36.0, 18.0, 12.5, MEDIUM, Align::Left, DIM);
            }
            Widget::NextPrayer => match a.next_prayer(now) {
                Some((i, at)) => {
                    g.icon(G_MOON, x + w - 30.0, y + 22.0, 14.0, TEAL);
                    g.text(crate::prayer::NAMES[i], x + 18.0, y + 40.0, w - 36.0, 32.0, 26.0, BOLD, Align::Left, WHITE);
                    g.text(&local_at(at).hhmm(), x + 18.0, y + 74.0, w - 36.0, 22.0, 16.0, SEMIBOLD, Align::Left, TEAL);
                    g.text(&countdown_text(at - now), x + 18.0, y + 98.0, w - 36.0, 20.0, 13.0, MEDIUM, Align::Left, DIM);
                }
                None => g.text("Turn on prayer times and set a location in Settings", x + 18.0, y + 40.0, w - 36.0, 60.0, 13.0, MEDIUM, Align::Left, FAINT),
            },
            Widget::Water => {
                let wt = &a.store.water;
                let frac = wt.on(now) as f32 / wt.goal_ml.max(1) as f32;
                let (rx, ry) = (x + 56.0, y + 86.0);
                g.stroke_circle(rx, ry, 34.0, 7.0, hex(0xFFFFFF, 0.1));
                g.arc(rx, ry, 34.0, 7.0, frac.min(1.0), if frac >= 1.0 { GREEN } else { CYAN });
                drop_icon(g, rx, ry, 9.0, CYAN);
                g.text(&format!("{:.1} L", wt.on(now) as f32 / 1000.0), x + 104.0, y + 58.0, w - 120.0, 30.0, 24.0, BOLD, Align::Left, WHITE);
                g.text(&format!("of {:.1} L · tap +{} ml", wt.goal_ml as f32 / 1000.0, wt.sip_ml), x + 104.0, y + 90.0, w - 120.0, 20.0, 12.5, MEDIUM, Align::Left, DIM);
            }
            Widget::Focus => {
                let f = &a.focus;
                let col = if matches!(f.phase, Phase::Short | Phase::Long) { GREEN } else { ORANGE };
                let (rx, ry) = (x + 56.0, y + 86.0);
                g.stroke_circle(rx, ry, 34.0, 7.0, hex(0xFFFFFF, 0.1));
                g.arc(rx, ry, 34.0, 7.0, f.progress(now), col);
                let left = if f.active() { f.left(now) } else { a.store.focus.focus_min as i64 * 60_000 };
                roll_text(a, g, "wtimer", &mmss(left), x + 104.0, y + 58.0, w - 120.0, 30.0, 24.0, BOLD, Align::Left, WHITE);
                let st = if f.running() { "Focusing · tap to pause" } else if f.active() { "Paused · tap to resume" } else { "Tap to start" };
                g.text(st, x + 104.0, y + 90.0, w - 120.0, 20.0, 12.5, MEDIUM, Align::Left, DIM);
            }
            Widget::WorldClock => {
                let wc = &a.store.widgets;
                let off = crate::sys::zone_offset_min(&wc.clock_tz, now).unwrap_or(wc.clock_offset_min) as i64;
                let t = (now / 60_000 + off).rem_euclid(1440);
                let (hh, mm) = (t / 60, t % 60);
                let (rx, ry, r) = (x + 56.0, y + 86.0, 34.0);
                g.stroke_circle(rx, ry, r, 2.0, hex(0xFFFFFF, 0.3));
                for k in 0..12 {
                    let ang = k as f32 / 12.0 * std::f32::consts::TAU;
                    g.circle(rx + (r - 5.0) * ang.sin(), ry - (r - 5.0) * ang.cos(), 1.2, FAINT);
                }
                let ha = ((hh % 12) as f32 + mm as f32 / 60.0) / 12.0 * std::f32::consts::TAU;
                let ma = mm as f32 / 60.0 * std::f32::consts::TAU;
                g.line(rx, ry, rx + 18.0 * ha.sin(), ry - 18.0 * ha.cos(), 3.0, WHITE);
                g.line(rx, ry, rx + 26.0 * ma.sin(), ry - 26.0 * ma.cos(), 2.0, ORANGE);
                g.circle(rx, ry, 2.6, ORANGE);
                g.text(&a.store.widgets.clock_city, x + 104.0, y + 46.0, w - 120.0, 22.0, 15.0, SEMIBOLD, Align::Left, WHITE);
                roll_text(a, g, "wclock", &format!("{hh:02}:{mm:02}"), x + 104.0, y + 70.0, w - 120.0, 30.0, 24.0, BOLD, Align::Left, WHITE);
                let diff = ((off as f64 / 60.0 - crate::store::tz_hours(now)) * 60.0).round() as i64;
                let d = offset_text(diff);
                g.text(&d, x + 104.0, y + 102.0, w - 120.0, 18.0, 12.5, MEDIUM, Align::Left, DIM);
            }
            Widget::Battery => {
                let (has, pct, ac) = a.battery;
                if !has {
                    g.text("No battery — this PC runs on mains power", x + 18.0, y + 44.0, w - 36.0, 60.0, 13.0, MEDIUM, Align::Left, FAINT);
                } else {
                    let (bx, by, bw, bh) = (x + 18.0, y + 52.0, 92.0, 44.0);
                    g.stroke_rrect(bx, by, bw, bh, 12.0, 2.0, hex(0xFFFFFF, 0.4));
                    g.fill_rrect(bx + bw + 3.0, by + 14.0, 5.0, 16.0, 2.5, hex(0xFFFFFF, 0.4));
                    let c = if ac { GREEN } else if pct <= 20 { RED } else { WHITE };
                    g.fill_rrect(bx + 5.0, by + 5.0, ((bw - 10.0) * pct as f32 / 100.0).max(4.0), bh - 10.0, 8.0, c);
                    roll_text(a, g, "wbatt", &format!("{pct}%"), x + 126.0, y + 48.0, w - 140.0, 32.0, 26.0, BOLD, Align::Left, WHITE);
                    let st = if ac { "Plugged in".to_string() } else { sys_battery_left().unwrap_or_else(|| "On battery".into()) };
                    g.text(&st, x + 126.0, y + 82.0, w - 140.0, 20.0, 12.5, MEDIUM, Align::Left, DIM);
                }
            }
            Widget::Moon => {
                let (age, illum) = crate::prayer::moon(now);
                moon_glyph(g, x + 56.0, y + 86.0, 32.0, age, hex(0xF5F0E1, 1.0));
                g.text(crate::prayer::moon_name(age), x + 104.0, y + 58.0, w - 120.0, 24.0, 16.0, SEMIBOLD, Align::Left, WHITE);
                g.text(&format!("{}% illuminated", (illum * 100.0).round()), x + 104.0, y + 84.0, w - 120.0, 20.0, 12.5, MEDIUM, Align::Left, DIM);
            }
            Widget::Weather => {
                let today = local_at(now);
                const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
                const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
                let date = format!("{} {} {}", DAYS[today.dow as usize % 7], today.day, MONTHS[(today.month as usize + 11) % 12]);
                g.text(&date, x + 18.0, y + 12.0, w - 36.0, 18.0, 12.0, MEDIUM, Align::Right, FAINT);
                match &a.weather {
                    _ if !a.store.prayer.located() => {
                        g.text("Set your location in Settings → Prayer → Detect", x + 18.0, y + 44.0, w - 36.0, 40.0, 13.0, MEDIUM, Align::Left, FAINT)
                    }
                    None => g.text("Getting the weather…", x + 18.0, y + 44.0, w - 36.0, 40.0, 13.0, MEDIUM, Align::Left, FAINT),
                    Some(wx) => {
                        let (label, sky, night) = crate::weather::describe(&wx.symbol);
                        let (ix, iy) = (x + w - 62.0, y + 70.0);
                        // A soft light in the colour of the sky, kept inside the card.
                        let mut c = crate::weather::sky_color(sky, night);
                        c[3] = 0.55;
                        g.clip(x, y, w, h);
                        g.blurred(18.0, || g.circle(ix, iy, 30.0, c));
                        g.unclip();
                        weather_icon(g, ix, iy, 30.0, sky, night);
                        roll_text(a, g, "wtemp", &format!("{}°", wx.temp.round() as i32), x + 18.0, y + 34.0, w * 0.5, 50.0, 40.0, BOLD, Align::Left, WHITE);
                        g.text(label, x + 18.0, y + 88.0, w - 36.0, 20.0, 14.0, SEMIBOLD, Align::Left, WHITE);
                        g.text(&format!("H {}°  L {}°", wx.hi.round() as i32, wx.lo.round() as i32), x + 18.0, y + 108.0, w - 36.0, 18.0, 12.5, MEDIUM, Align::Left, DIM);
                    }
                }
            }
            Widget::Countdown => {
                let wc = &a.store.widgets;
                match crate::store::days_until(&local_at(now).key(), &wc.countdown_date) {
                    Some(d) => {
                        g.text(&wc.countdown_title, x + 18.0, y + 36.0, w - 36.0, 22.0, 15.0, SEMIBOLD, Align::Left, WHITE);
                        roll_text(a, g, "wcount", &d.abs().to_string(), x + 18.0, y + 60.0, w - 36.0, 50.0, 44.0, BOLD, Align::Left, PURPLE);
                        g.text(if d >= 0 { if d == 1 { "day to go" } else { "days to go" } } else { "days ago" }, x + 18.0, y + 110.0, w - 36.0, 20.0, 13.0, MEDIUM, Align::Left, DIM);
                    }
                    None => g.text("Set a countdown date in Settings", x + 18.0, y + 44.0, w - 36.0, 40.0, 13.0, MEDIUM, Align::Left, FAINT),
                }
            }
        }
        g.set_xf(old);
        if let Some(t) = tap {
            self.hit([x, y, w, h], t);
        }
    }

    // ---------------- Prayer ----------------

    fn prayer(&mut self, l: f32, w: f32) {
        let (a, g) = (self.a, self.g);
        let now = now_ms();
        let Some(t) = a.prayer_times(now) else {
            g.icon(G_MOON, l + w / 2.0, TOP + 34.0, 22.0, TEAL);
            g.text("Prayer times need your location", l, TOP + 54.0, w, 24.0, 16.0, SEMIBOLD, Align::Center, WHITE);
            g.text("Calculated on your PC — nothing leaves it", l, TOP + 78.0, w, 20.0, 13.0, REGULAR, Align::Center, DIM);
            self.pill([l + w / 2.0 - 70.0, TOP + 110.0, 140.0, 36.0], "Open Settings", Act::OpenSettings, BLUE, WHITE);
            return;
        };
        let Some((_, at_of)) = a.prayer_day(now) else { return };
        let at = |i: usize| t.0[i].map(&at_of);
        // Sun arc between sunrise and sunset.
        let (ax, ay, rx, ry) = (l + PAD + 130.0, TOP + 116.0, 118.0, 92.0);
        g.line(ax - rx - 10.0, ay, ax + rx + 10.0, ay, 1.2, hex(0xFFFFFF, 0.18));
        let pt = |f: f32| {
            let ang = std::f32::consts::PI * (1.0 - f.clamp(0.0, 1.0));
            (ax + rx * ang.cos(), ay - ry * ang.sin())
        };
        let steps = 48;
        for k in 0..steps {
            let (x0, y0) = pt(k as f32 / steps as f32);
            let (x1, y1) = pt((k + 1) as f32 / steps as f32);
            g.line(x0, y0, x1, y1, 2.0, hex(0xFFFFFF, 0.16));
        }
        if let (Some(rise), Some(set)) = (at(1), at(4)) {
            let span = (set - rise).max(1) as f32;
            let f = (now - rise) as f32 / span;
            let day = (0.0..=1.0).contains(&f);
            if day {
                let n = (steps as f32 * f) as usize;
                for k in 0..n {
                    let (x0, y0) = pt(k as f32 / steps as f32);
                    let (x1, y1) = pt(((k + 1) as f32 / steps as f32).min(f));
                    g.line(x0, y0, x1, y1, 3.0, ORANGE);
                }
            }
            for i in [2usize, 3] {
                if let Some(p) = at(i) {
                    let (px, py) = pt((p - rise) as f32 / span);
                    g.circle(px, py, 3.5, hex(0xFFFFFF, 0.8));
                    g.text(crate::prayer::NAMES[i], px - 30.0, py - 26.0, 60.0, 16.0, 11.0, MEDIUM, Align::Center, DIM);
                }
            }
            if day {
                let (sx, sy) = pt(f);
                g.circle(sx, sy, 15.0, hex(0xFF9F0A, 0.18));
                g.circle(sx, sy, 8.0, ORANGE);
            } else {
                g.icon(G_MOON, ax, ay + 24.0, 16.0, TEAL);
            }
            g.text(&local_at(rise).hhmm(), ax - rx - 30.0, ay + 6.0, 60.0, 18.0, 11.5, MEDIUM, Align::Center, DIM);
            g.text(&local_at(set).hhmm(), ax + rx - 30.0, ay + 6.0, 60.0, 18.0, 11.5, MEDIUM, Align::Center, DIM);
        }
        if let Some((i, at_ms)) = a.next_prayer(now) {
            g.text(&format!("{} {}", crate::prayer::NAMES[i], countdown_text(at_ms - now)), ax - rx, ay + 32.0, rx * 2.0, 22.0, 14.0, SEMIBOLD, Align::Center, TEAL);
        }
        // Times list
        let lx = l + PAD + 300.0;
        let lw = l + w - PAD - lx;
        let next = a.next_prayer(now).map(|n| n.0);
        for (row, i) in (0..6usize).enumerate() {
            let y = TOP - 8.0 + row as f32 * 27.0;
            let is_next = next == Some(i);
            if is_next {
                g.fill_rrect(lx - 10.0, y, lw + 20.0, 26.0, 9.0, hex(0x40C8E0, 0.18));
            }
            let c = if i == 1 { FAINT } else if is_next { WHITE } else { DIM };
            g.text(crate::prayer::NAMES[i], lx, y, lw * 0.6, 26.0, 14.0, if is_next { SEMIBOLD } else { MEDIUM }, Align::Left, c);
            let tm = t.0[i].map(crate::prayer::hm).unwrap_or_else(|| "—".into());
            g.text(&tm, lx, y, lw, 26.0, 14.0, if is_next { BOLD } else { MEDIUM }, Align::Right, c);
        }
        let place = &a.store.prayer.place;
        let sub = if place.is_empty() { a.store.prayer.method.label().to_string() } else { format!("{place} · {}", a.store.prayer.method.label()) };
        g.text(&sub, lx - 10.0, TOP - 8.0 + 6.0 * 27.0 + 4.0, lw + 20.0, 18.0, 11.5, MEDIUM, Align::Right, FAINT);
    }
}

fn sys_battery_left() -> Option<String> {
    let mut s = windows::Win32::System::Power::SYSTEM_POWER_STATUS::default();
    unsafe { windows::Win32::System::Power::GetSystemPowerStatus(&mut s).ok()? };
    let secs = s.BatteryLifeTime;
    (secs != u32::MAX && secs > 0).then(|| format!("{} h {} min left", secs / 3600, secs / 60 % 60))
}

#[cfg(test)]
mod tests {
    #[test]
    fn offsets_read_naturally() {
        assert_eq!(super::offset_text(195), "+3 h 15 min");
        assert_eq!(super::offset_text(-300), "−5 h");
        assert_eq!(super::offset_text(30), "+30 min");
        assert_eq!(super::offset_text(0), "Same time");
    }
}
