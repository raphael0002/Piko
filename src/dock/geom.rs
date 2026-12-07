//! Dock magnification: a raised-cosine wave around the pointer, with the point under the pointer
//! locked in place (focal lock), so the icon you're aiming at never slides sideways and the row
//! grows outward on both sides. Pure maths, no Win32: everything the dock draws and hit-tests
//! comes from one `solve` call per frame.
//!
//! For item i with centre cᵢ in the *unmagnified* row, pointer x, influence radius R, intensity k:
//!   u = |x − cᵢ| / R,  sᵢ = 1 + (M/T − 1)·k·(1 + cos πu)/2  (u < 1),  sᵢ = 1 otherwise.
//! The raised cosine reaches zero with zero slope, so the wave has no kink where it ends.
//! Only icons grow (by T·(sᵢ − 1)); gaps, separators and spacers keep their width.
//!
//! Styles share the curve: Smooth is the plain wave; Wave adds a sine ripple that lifts the
//! neighbours; Hop doesn't grow at all, the icon under the pointer lifts instead; Lens grows
//! icons in place without pushing their neighbours (they overlap, bigger on top), for crowded docks.
//! Elastic is Muelle's model (see `elastic`): no focal lock, the row stays centred and both of its
//! ends grow equally.

/// One slot in the row, along the dock's main axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Item {
    /// Unmagnified width (icon tile plus its gap, or a separator / spacer).
    pub w: f32,
    /// Icons magnify; separators and spacers don't.
    pub grows: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Smooth,
    Wave,
    Hop,
    Lens,
    Elastic,
}

impl Style {
    pub fn from_u8(v: u8) -> Self {
        [Style::Smooth, Style::Wave, Style::Hop, Style::Lens, Style::Elastic][(v as usize).min(4)]
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Params {
    /// Tile size T.
    pub tile: f32,
    /// Magnified size M (≥ T).
    pub max: f32,
    /// Influence radius R (wave half-width).
    pub radius: f32,
    pub style: Style,
    /// Extra rise of the icon under the pointer at full intensity (DIPs).
    pub lift: f32,
    /// The row is kept inside (min, max) while it fits (the screen, less a margin).
    pub bounds: (f32, f32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Solved {
    /// Left edge of each item.
    pub x: Vec<f32>,
    /// Width of each item.
    pub w: Vec<f32>,
    /// Icon scale of each item (1 for separators and spacers).
    pub s: Vec<f32>,
    /// How far each icon rises off the shelf (DIPs; Wave, Hop and the lift knob).
    pub lift: Vec<f32>,
    /// The whole row: left edge and width (the shelf wraps this plus its padding).
    pub left: f32,
    pub width: f32,
}

/// Lay out `items`, whose unmagnified row starts at `origin`. `pointer` is kept after the pointer
/// leaves so the wave collapses in place as `k` (0..1) springs back to 0.
pub fn solve(items: &[Item], origin: f32, pointer: Option<f32>, k: f32, p: &Params) -> Solved {
    let n = items.len();
    let mut starts = Vec::with_capacity(n);
    let mut acc = origin;
    for it in items {
        starts.push(acc);
        acc += it.w;
    }
    let base_total = acc - origin;
    let k = k.clamp(0.0, 1.0);
    if p.style == Style::Elastic {
        return elastic(items, &starts, origin, base_total, pointer, k, p);
    }
    let hop = p.style == Style::Hop;
    let amp = if hop { 0.0 } else { (p.max / p.tile.max(1.0) - 1.0).max(0.0) * k };
    let pi = std::f32::consts::PI;
    // Distance of each item's base centre from the pointer, in radii (∞ without a pointer).
    let u: Vec<f32> = items
        .iter()
        .zip(&starts)
        .map(|(it, &x0)| match pointer {
            Some(px) if it.grows && p.radius > 0.0 => (px - (x0 + it.w / 2.0)).abs() / p.radius,
            _ => f32::INFINITY,
        })
        .collect();
    let bump = |u: f32| if u < 1.0 { (1.0 + (pi * u).cos()) / 2.0 } else { 0.0 };
    let s: Vec<f32> = u.iter().map(|&u| 1.0 + amp * bump(u)).collect();
    let lift: Vec<f32> = items
        .iter()
        .zip(&u)
        .map(|(it, &u)| {
            let r = p.radius.max(1e-3);
            match p.style {
                // The icon under the pointer hops: a narrow bump one tile wide.
                Style::Hop => 0.15 * p.tile * k * bump(u * r / it.w.max(1.0)),
                Style::Wave => p.lift * k * bump(u) + 0.08 * p.tile * k * if u < 1.0 { (pi * u).sin() } else { 0.0 },
                _ => p.lift * k * bump(u),
            }
        })
        .collect();
    let lens = p.style == Style::Lens || hop;
    let w: Vec<f32> = items.iter().zip(&s).map(|(it, si)| it.w + if it.grows && !lens { p.tile * (si - 1.0) } else { 0.0 }).collect();
    let width: f32 = w.iter().sum();
    // Focal lock: the point under the pointer keeps its screen position.
    let mut left = match pointer {
        Some(px) if n > 0 && amp > 0.0 && !lens => {
            let a = px.clamp(origin, origin + base_total);
            let j = starts.iter().rposition(|&x0| x0 <= a).unwrap_or(0);
            let f = if items[j].w > 0.0 { ((a - starts[j]) / items[j].w).clamp(0.0, 1.0) } else { 0.0 };
            let xm: f32 = w[..j].iter().sum::<f32>() + f * w[j];
            a - xm
        }
        _ => origin,
    };
    // Stay on screen: a row that would cross an edge shifts inward by the overflow.
    if width <= p.bounds.1 - p.bounds.0 {
        left = left.clamp(p.bounds.0, p.bounds.1 - width);
    }
    let mut x = Vec::with_capacity(n);
    let mut acc = left;
    for wi in &w {
        x.push(acc);
        acc += wi;
    }
    Solved { x, w, s, lift, left, width }
}

/// Muelle's elastic band (MIT, crafter-station/Muelle, `muelle-core/src/magnify.rs`): the row
/// stretches like a band around the pointer. Local stretch at distance d is 1 + a·f(d/R), with f
/// the inverted smoothstep 1 − 3d² + 2d³; centres move by its closed-form integral, so icons never
/// overlap, nothing jumps, and the two ends of the row grow by the same amount (it stays centred).
fn elastic(items: &[Item], starts: &[f32], origin: f32, total: f32, pointer: Option<f32>, k: f32, p: &Params) -> Solved {
    let amp = if pointer.is_some() && !items.is_empty() { (p.max / p.tile.max(1.0) - 1.0).max(0.0) * k } else { 0.0 };
    let px = pointer.unwrap_or(origin);
    let r = p.radius.max(f32::EPSILON);
    let falloff = |d: f32| {
        let d = d.abs().min(1.0);
        1.0 - 3.0 * d * d + 2.0 * d * d * d
    };
    // ∫₀ᵘ f, odd and clamped at ±½.
    let integral = |u: f32| {
        let d = u.abs().min(1.0);
        (d - d * d * d + d * d * d * d / 2.0).copysign(u)
    };
    let shift = |x: f32| amp * r * integral((x - px) / r);
    let centring = -(shift(origin) + shift(origin + total)) / 2.0;
    let mut left = origin + shift(origin) + centring;
    let width = total + shift(origin + total) - shift(origin);
    let mut x = Vec::with_capacity(items.len());
    let (mut w, mut s, mut lift) = (Vec::with_capacity(items.len()), Vec::with_capacity(items.len()), Vec::with_capacity(items.len()));
    for (it, &x0) in items.iter().zip(starts) {
        let c = x0 + it.w / 2.0;
        let f = if it.grows { falloff((c - px) / r) } else { 0.0 };
        let si = 1.0 + amp * f;
        let wi = it.w + if it.grows { p.tile * (si - 1.0) } else { 0.0 };
        x.push(c + shift(c) + centring - wi / 2.0);
        w.push(wi);
        s.push(si);
        lift.push(if pointer.is_some() { p.lift * k * f } else { 0.0 });
    }
    // Stay on screen: a row that would cross an edge shifts inward by the overflow.
    if width <= p.bounds.1 - p.bounds.0 {
        let to = left.clamp(p.bounds.0, p.bounds.1 - width);
        x.iter_mut().for_each(|v| *v += to - left);
        left = to;
    }
    Solved { x, w, s, lift, left, width }
}

/// Tile size that makes the unmagnified row fit `avail`, never above `want` or below 16
/// (the system Dock shrinks its icons instead of scrolling). `units` = row width in tiles,
/// `fixed` = the part that doesn't scale with T.
pub fn fit_tile(units: f32, fixed: f32, avail: f32, want: f32) -> f32 {
    if units <= 0.0 {
        return want;
    }
    ((avail - fixed) / units).min(want).max(16.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: f32 = 56.0;
    const GAP: f32 = T * 0.08;

    fn params() -> Params {
        Params { tile: T, max: 2.0 * T, radius: 3.0 * T, style: Style::Smooth, lift: 0.0, bounds: (-1e6, 1e6) }
    }

    fn row(n: usize) -> Vec<Item> {
        let mut v: Vec<Item> = (0..n).map(|_| Item { w: T + GAP, grows: true }).collect();
        if n > 4 {
            v.insert(4, Item { w: T * 0.5, grows: false }); // a separator
        }
        v
    }

    fn total_base(items: &[Item]) -> f32 {
        items.iter().map(|i| i.w).sum()
    }

    /// Screen position of the content point that sits at base position `a`.
    fn mapped(items: &[Item], g: &Solved, origin: f32, a: f32) -> f32 {
        let mut x0 = origin;
        for (i, it) in items.iter().enumerate() {
            if a <= x0 + it.w || i == items.len() - 1 {
                let f = ((a - x0) / it.w).clamp(0.0, 1.0);
                return g.x[i] + f * g.w[i];
            }
            x0 += it.w;
        }
        unreachable!()
    }

    #[test]
    fn focal_lock_keeps_the_point_under_the_pointer() {
        let items = row(14);
        let (o, total) = (100.0, total_base(&items));
        for step in 0..=1000 {
            let px = o + total * step as f32 / 1000.0;
            let g = solve(&items, o, Some(px), 1.0, &params());
            assert!((mapped(&items, &g, o, px) - px).abs() < 0.01, "drifted at {px}");
        }
    }

    #[test]
    fn small_pointer_moves_make_small_changes() {
        let items = row(14);
        let (o, total) = (0.0, total_base(&items));
        let mut prev = solve(&items, o, Some(o - 40.0), 1.0, &params());
        let mut px = o - 40.0;
        while px < o + total + 40.0 {
            px += 0.5;
            let g = solve(&items, o, Some(px), 1.0, &params());
            for i in 0..items.len() {
                assert!((g.w[i] - prev.w[i]).abs() <= 1.0, "width jump at {px}");
                assert!((g.x[i] - prev.x[i]).abs() <= 1.0, "position jump at {px}");
            }
            prev = g;
        }
    }

    #[test]
    fn zero_intensity_is_the_base_row() {
        let items = row(10);
        let g = solve(&items, 7.0, Some(200.0), 0.0, &params());
        let base = solve(&items, 7.0, None, 1.0, &params());
        assert_eq!(g, base);
        assert_eq!(g.left, 7.0);
        assert!((g.width - total_base(&items)).abs() < 1e-3);
        assert!(g.s.iter().all(|&s| s == 1.0));
    }

    #[test]
    fn growth_is_bounded_by_the_wave() {
        let items = row(30);
        let p = params();
        let (o, total) = (0.0, total_base(&items));
        let bound = total + (p.max / p.tile - 1.0) * p.radius + 0.5;
        for step in 0..=300 {
            let g = solve(&items, o, Some(o + total * step as f32 / 300.0), 1.0, &p);
            assert!(g.width <= bound, "{} > {bound}", g.width);
        }
    }

    #[test]
    fn pointer_on_a_centre_is_symmetric() {
        let items: Vec<Item> = (0..15).map(|_| Item { w: T, grows: true }).collect();
        let g = solve(&items, 0.0, Some(7.5 * T), 1.0, &params());
        for d in 1..=4 {
            assert!((g.w[7 - d] - g.w[7 + d]).abs() < 1e-3);
        }
        assert!((g.s[7] - 2.0).abs() < 1e-4, "the icon under the pointer reaches M");
    }

    #[test]
    fn separators_and_spacers_never_grow() {
        let items = row(10);
        let sep_x = total_base(&items[..4]) + T * 0.25;
        let g = solve(&items, 0.0, Some(sep_x), 1.0, &params());
        assert_eq!(g.w[4], T * 0.5);
        assert_eq!(g.s[4], 1.0);
    }

    #[test]
    fn row_stays_near_its_base_span() {
        // Focal lock pushes growth outward; at the very ends it all goes one way, bounded by the wave.
        let items = row(12);
        let p = params();
        let total = total_base(&items);
        let extra = (p.max / p.tile - 1.0) * p.radius + 0.5;
        for px in [-50.0, 0.0, total / 2.0, total, total + 50.0] {
            let g = solve(&items, 0.0, Some(px), 1.0, &p);
            assert!(g.left >= -extra && g.left + g.width <= total + extra);
        }
    }

    #[test]
    fn elastic_keeps_the_row_centred_and_never_overlaps() {
        // Muelle's numbers: 48 px icons, 12 px gaps (one 60 px cell each), 77 px magnified, a reach of 3 cells.
        let items: Vec<Item> = (0..12).map(|_| Item { w: 60.0, grows: true }).collect();
        let p = Params { tile: 60.0, max: 60.0 * 77.0 / 48.0, radius: 180.0, style: Style::Elastic, lift: 0.0, bounds: (-1e6, 1e6) };
        let total = 720.0;
        let rest = solve(&items, 0.0, Some(137.0), 0.0, &p);
        assert_eq!((rest.left, rest.width), (0.0, total), "at rest it is the plain row");
        assert!(rest.s.iter().all(|&s| s == 1.0));
        for step in 0..=144 {
            let px = step as f32 * 5.0;
            let g = solve(&items, 0.0, Some(px), 1.0, &p);
            // Both ends move out by the same amount.
            assert!((-g.left - (g.left + g.width - total)).abs() < 1e-3, "off centre at {px}");
            // Icons (48 px of each cell, scaled) never overlap.
            let icon = |i: usize| (g.x[i] + g.w[i] / 2.0, 48.0 * g.s[i]);
            for i in 1..items.len() {
                let ((a, wa), (b, wb)) = (icon(i - 1), icon(i));
                assert!(a + wa / 2.0 <= b - wb / 2.0 + 1e-3, "icons {i} overlap at {px}");
            }
        }
        // Under the pointer: the full 77 px; growth with the pointer mid-row is (M − 1)·R.
        let mid = solve(&items, 0.0, Some(390.0), 1.0, &p);
        assert!((mid.s[6] * 48.0 - 77.0).abs() < 0.01);
        assert!((mid.width - total - (77.0 / 48.0 - 1.0) * 180.0).abs() < 1e-2);
    }

    #[test]
    fn fit_tile_shrinks_to_fit_and_never_grows() {
        assert_eq!(fit_tile(10.0, 20.0, 2000.0, 56.0), 56.0);
        assert!((fit_tile(60.0, 20.0, 1920.0, 56.0) - 31.666_666).abs() < 1e-3);
        assert_eq!(fit_tile(500.0, 0.0, 1000.0, 56.0), 16.0);
        assert_eq!(fit_tile(0.0, 0.0, 1000.0, 56.0), 56.0);
    }

    #[test]
    fn lens_and_hop_never_push_neighbours() {
        let items = row(10);
        let base = solve(&items, 0.0, None, 0.0, &params());
        for style in [Style::Lens, Style::Hop] {
            let p = Params { style, ..params() };
            let g = solve(&items, 0.0, Some(300.0), 1.0, &p);
            assert_eq!(g.x, base.x, "{style:?} keeps every slot in place");
            assert_eq!(g.w, base.w);
            if style == Style::Lens {
                assert!(g.s.iter().cloned().fold(0.0, f32::max) > 1.9, "lens still magnifies");
            } else {
                assert!(g.s.iter().all(|&s| s == 1.0), "hop doesn't grow");
                assert!(g.lift.iter().cloned().fold(0.0, f32::max) > 0.14 * T, "the icon under the pointer hops");
            }
        }
    }

    #[test]
    fn wave_ripples_neighbours_and_lift_is_continuous() {
        let items = row(14);
        let p = Params { style: Style::Wave, lift: 0.1 * T, ..params() };
        let mut prev: Option<Solved> = None;
        for step in 0..=600 {
            let g = solve(&items, 0.0, Some(step as f32 * 1.5), 1.0, &p);
            if let Some(prev) = &prev {
                for i in 0..items.len() {
                    assert!((g.lift[i] - prev.lift[i]).abs() <= 1.0, "lift jump at {step}");
                }
            }
            prev = Some(g);
        }
        let g = solve(&items, 0.0, Some(400.0), 0.0, &p);
        assert!(g.lift.iter().all(|&v| v == 0.0), "no lift at rest");
    }

    #[test]
    fn the_row_stays_on_screen() {
        let items = row(10);
        let total = total_base(&items);
        let right = total + 4.0 * T;
        let p = Params { bounds: (0.0, right), ..params() };
        for px in [0.0, 10.0, total - 10.0, total] {
            // The row sits near the left edge, so magnifying its first icons would push it off.
            let g = solve(&items, 4.0, Some(px + 4.0), 1.0, &p);
            assert!(g.width < right);
            assert!(g.left >= 0.0 && g.left + g.width <= right + 1e-3, "off screen at {px}: {} + {}", g.left, g.width);
        }
    }
}
