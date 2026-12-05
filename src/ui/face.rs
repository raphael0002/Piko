//! The resting companion, drawn from the continuous features in `crate::face` (each one a
//! spring), so every expression change is one shape morphing, never two drawings swapping.

use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;

use super::{faded, fill_poly};
use crate::app::App;
use crate::gfx::*;
use crate::store::now_ms;
use crate::theme::{BLACK, CYAN, PINK, WHITE, YELLOW};

/// A water drop (the companion's tear).
fn drop_shape(g: &Gfx, cx: f32, cy: f32, s: f32, c: Rgba) {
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

fn heart(g: &Gfx, cx: f32, cy: f32, s: f32, c: Rgba) {
    if let Some(geo) = g.geometry(|p| unsafe {
        p.BeginFigure(v2(cx, cy + s * 0.9), D2D1_FIGURE_BEGIN_FILLED);
        p.AddBezier(&D2D1_BEZIER_SEGMENT { point1: v2(cx - s * 1.3, cy), point2: v2(cx - s * 0.9, cy - s * 1.1), point3: v2(cx, cy - s * 0.35) });
        p.AddBezier(&D2D1_BEZIER_SEGMENT { point1: v2(cx + s * 0.9, cy - s * 1.1), point2: v2(cx + s * 1.3, cy), point3: v2(cx, cy + s * 0.9) });
        p.EndFigure(D2D1_FIGURE_END_CLOSED);
    }) {
        g.fill_geom(&geo, c);
    }
}

/// Companion eyes: open (blinking), dozing (closed lids), or any of its expressions.
pub(super) fn eyes(a: &App, g: &Gfx, cx: f32, cy: f32) {
    use crate::face::*;
    let p: [f32; N] = std::array::from_fn(|i| a.face[i].value);
    let t = (now_ms() % 600_000) as f32 / 1000.0;
    let blink = a.blink.value.clamp(0.0, 1.0);
    let gap = 13.0;
    // Laughing hops; gaze moves the whole face a little, like a real head turning.
    let hop = if a.anim_ok { -(t * 9.0).sin().abs() * 2.6 * p[BOUNCE].clamp(0.0, 1.0) } else { 0.0 };
    let cy = cy + hop + p[GY] * 2.2;
    let arc = |x: f32, y: f32, r: f32, lift: f32, width: f32, c: Rgba| {
        if let Some(geo) = g.geometry(|s| unsafe {
            s.BeginFigure(v2(x - r, y), D2D1_FIGURE_BEGIN_HOLLOW);
            s.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT { point1: v2(x, y - lift), point2: v2(x + r, y) });
            s.EndFigure(D2D1_FIGURE_END_OPEN);
        }) {
            g.stroke_geom(&geo, width, c);
        }
    };
    for side in [-1.0f32, 1.0] {
        let x = cx + side * gap + p[GX] * 5.5;
        // Head tilt: one eye sits a little higher than the other.
        let ey = cy - side * p[ROLL] * 2.6;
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
                g.fill_rrect(x - w / 2.0, ey - h / 2.0, w, h, (w / 2.0).min(h / 2.0), WHITE);
                // A catch-light makes the eye read as alive (only when it's open enough to hold one).
                if h > 7.0 {
                    g.circle(x + w * 0.18 + p[GX] * 0.8, ey - h * 0.22, 1.1, hex(0x000000, 0.35));
                }
                // A lid cut at an angle: grumpy = inner corners down, sad/sleepy = outer corners down.
                let tilt = p[TILT];
                if tilt.abs() > 0.03 {
                    let drop = h * 0.62 * tilt.abs().min(1.0) + 1.5;
                    let top = ey - h / 2.0 - 1.0;
                    let (lx, rx) = (x - w / 2.0 - 1.5, x + w / 2.0 + 1.5);
                    let inner_right = side < 0.0;
                    let (yl, yr) = if (tilt > 0.0) == inner_right { (top, top + drop) } else { (top + drop, top) };
                    fill_poly(g, &[(lx, top - 4.0), (rx, top - 4.0), (rx, yr), (lx, yl)], 0.0, BLACK);
                }
            });
        }
        if arcs > 0.01 {
            // Happy ^ — the arc rises as the eye squashes into it.
            faded(g, arcs, || arc(x, ey + 2.0, 5.0 * size, 3.0 + 5.0 * arcs, 2.4, WHITE));
        }
        if p[HEART] > 0.01 {
            let k = p[HEART].clamp(0.0, 1.2);
            // Hearts beat gently while shown.
            let beat = if a.anim_ok { 1.0 + 0.08 * (t * 7.0).sin().max(0.0) } else { 1.0 };
            faded(g, k.min(1.0), || heart(g, x, ey + 0.5, 6.2 * (0.45 + 0.55 * k) * beat, PINK));
        }
        if p[STAR] > 0.01 {
            let k = p[STAR].clamp(0.0, 1.2);
            let spin = if a.anim_ok { (t * 2.2 + side).sin() * 0.25 } else { 0.0 };
            let r = 6.4 * (0.45 + 0.55 * k);
            let pts: Vec<(f32, f32)> = (0..10)
                .map(|i| {
                    let ang = -std::f32::consts::FRAC_PI_2 + spin + i as f32 * std::f32::consts::PI / 5.0;
                    let rr = if i % 2 == 0 { r } else { r * 0.45 };
                    (x + ang.cos() * rr, ey + ang.sin() * rr)
                })
                .collect();
            faded(g, k.min(1.0), || fill_poly(g, &pts, 0.0, YELLOW));
        }
        if p[SPIN] > 0.01 {
            let k = p[SPIN].clamp(0.0, 1.0);
            let ang = t * 8.0 * side;
            faded(g, k, || {
                g.stroke_circle(x, ey, 4.6, 1.5, WHITE);
                g.circle(x + ang.cos() * 2.3, ey + ang.sin() * 2.3, 1.7, WHITE);
            });
        }
        if p[BLUSH] > 0.01 {
            g.circle(cx + side * (gap + 6.5), ey + 5.5, 3.2, hex(0xFF6B8A, 0.5 * p[BLUSH].clamp(0.0, 1.0)));
        }
    }
    let mx = cx + p[GX] * 3.0;
    if p[MOUTH_O] > 0.01 {
        let k = p[MOUTH_O].clamp(0.0, 1.4);
        faded(g, k.min(1.0), || g.stroke_circle(mx, cy + 9.0, 1.0 + 1.8 * k, 1.5, WHITE));
    }
    if p[MOUTH_SMILE] > 0.01 {
        let k = p[MOUTH_SMILE].clamp(0.0, 1.2);
        // A smug smile leans to one side with the head tilt.
        let lean = p[ROLL] * 1.5;
        faded(g, k.min(1.0), || arc(mx + lean, cy + 7.5, 4.0 + 1.0 * k, -(2.5 + 3.0 * k), 1.8, WHITE));
    }
    if p[TEAR] > 0.01 {
        let k = p[TEAR].clamp(0.0, 1.0);
        let fall = if a.anim_ok { (t * 0.7).fract() } else { 0.3 };
        faded(g, k * (1.0 - fall * 0.6), || drop_shape(g, cx - gap - 2.5 + p[GX] * 5.5, cy + 6.0 + 5.0 * fall, 2.2, CYAN));
    }
    // Dozing: a "z" drifts up and fades.
    if a.companion_state().0 >= 2 {
        let z = a.zfloat.value.clamp(0.0, 1.0);
        faded(g, (1.0 - z) * 0.9, || g.text("z", cx + gap + 7.0 + 4.0 * z, cy - 8.0 - 8.0 * z, 14.0, 14.0, 9.0 + 3.0 * z, BOLD, Align::Left, WHITE));
    }
}
