//! Drawing the dock (`crate::dock`): glass shelf, icons, running dots, separators, badges, the
//! hover label, the dragged tile and poofs. Everything is placed from `Dock.lay`, the same numbers
//! hit-testing uses. Proportions follow the Mac's: the shelf is 1.4 tiles deep, icon art fills 86 %
//! of its tile (the rest is the breathing room between icons), dots sit in the bottom padding.
//!
//! Composition layers (see gfx.rs): the frosted glass is clipped to the shelf, the content layer
//! covers the whole window (shadow, magnified icons and the label reach outside the shelf).

use std::collections::{HashMap, HashSet};

use windows::core::Interface;
use windows::Win32::Graphics::Direct2D::ID2D1Geometry;

use crate::dock::{icon_key, Dock, Slot, SlotKind};
use crate::gfx::{hex, Align, Image, Rgba, BOLD, MEDIUM, SEMIBOLD};
use crate::dock::theme::{self, Indicator, Tokens};
use crate::store::DockCfg;
use crate::theme::{BLUE, ORANGE, RED, WHITE};

#[derive(Clone, Copy)]
pub struct Style {
    /// Glass allowed: Windows' transparency effects on, Reduce transparency off.
    pub transparency: bool,
    /// The app's appearance is dark (`App::theme_dark`).
    pub dark: bool,
    pub high_contrast: bool,
    /// Windows' animation effects are on (off: no poof, auto-hide fades instead of sliding).
    pub anim_ok: bool,
}

/// How the shelf looks this frame: tint, how much frosted glass shows through, and whether marks
/// on it (dots, separators, label) are dark (light shelf) or light.
struct Look {
    tint: Rgba,
    glass: f32,
    dark_ink: bool,
    /// Index into the theme's light/dark colour pairs.
    pair: usize,
}

fn look(tk: &Tokens, st: Style) -> Look {
    if st.high_contrast {
        return Look { tint: [0.0, 0.0, 0.0, 1.0], glass: 0.0, dark_ink: false, pair: 1 };
    }
    let pair = st.dark as usize;
    let mut tint = theme::tint(tk, pair);
    // Solid (Reduce transparency, or Windows' transparency effects off): the tint, opaque.
    let solid = !st.transparency;
    if solid {
        let c = theme::over(tint, if pair == 0 { [0.93; 3] } else { [0.12; 3] });
        tint = [c[0], c[1], c[2], 0.97];
    }
    // Dark marks on the Light appearance, light ones on Dark; a theme whose tint is itself dark
    // (Graphite) or a dark wallpaper gets light marks either way.
    let own = theme::luminance([tint[0], tint[1], tint[2]]);
    let dark_ink = if tk.wallpaper { own > 0.4 } else { pair == 0 && !(own < 0.1 && tint[3] >= 0.4) };
    Look { tint, glass: if solid || !tk.shelf { 0.0 } else { tk.glass }, dark_ink, pair }
}

/// Returns false if the surface couldn't be drawn this frame.
/// `attention`: slots whose app is asking for it (orange dot). `focus`: the slot keyboard focus is on.
pub fn draw(d: &Dock, cfg: &DockCfg, tk: &Tokens, thumbs: &HashMap<u64, Image>, st: Style, attention: &HashSet<String>, focus: Option<&str>) -> bool {
    let g = &d.gfx;
    let l = &d.lay;
    if l.x.len() != d.slots.len() || !g.begin(d.scale) {
        return false;
    }
    let shown = d.reveal.value.clamp(0.0, 1.0);
    let lk = look(tk, st);
    let ink = |a: f32| if lk.dark_ink { hex(0x000000, a) } else { hex(0xFFFFFF, a) };
    let sr = d.rect(l.shelf_m, l.gap + l.off, l.shelf_w, l.shelf_h);
    let radius = (l.shelf_h * tk.radius).min(l.shelf_h / 2.0);
    // Glass and its clip (pixels). Composition edges are aliased: the clip sits 1 px inside the
    // shelf and the visible edge is the anti-aliased Direct2D body drawn below.
    if let Some(key) = g.shape_changed([sr[0], sr[1], sr[2], sr[3], radius, d.scale, lk.glass * shown], lk.tint) {
        let s = d.scale;
        let inner = super::rrect_path(g, s, sr[0] + 1.0 / s, sr[1] + 1.0 / s, sr[2] - 2.0 / s, sr[3] - 2.0 / s, radius).and_then(|p| p.cast::<ID2D1Geometry>().ok());
        let all = super::rrect_path(g, s, 0.0, 0.0, d.w, d.h, 0.0).and_then(|p| p.cast::<ID2D1Geometry>().ok());
        if let (Some(inner), Some(all)) = (inner, all) {
            if g.set_shapes([&inner, &inner, &all], [0.0; 4], lk.glass * shown).is_ok() {
                g.shape_applied(key);
            }
        }
    }
    if shown > 0.002 && (tk.shelf || st.high_contrast) {
        if cfg.shadow && tk.shadow > 0.0 {
            g.alpha.set(shown);
            g.blurred(tk.shadow_blur, || g.fill_rrect(sr[0], sr[1] + tk.shadow_y, sr[2], sr[3], radius, hex(0x000000, tk.shadow)));
            g.alpha.set(1.0);
        }
        if let Some(body) = super::rrect_path(g, 1.0, sr[0], sr[1], sr[2], sr[3], radius) {
            if lk.glass > 0.0 {
                // The shadow is the glass's, under it: it must not darken the glass itself (Muelle's
                // sits under an opaque blurred backdrop, so it only ever shows outside).
                g.clear_geom(&body);
            }
            g.fill_geom(&body, [lk.tint[0], lk.tint[1], lk.tint[2], lk.tint[3] * shown]);
            let lens = tk.lens && lk.glass > 0.0 && !st.high_contrast;
            // Muelle's reflection axis: down the shelf; with the lens, away from the screen edge.
            let (from, to) = match (lens, d.edge) {
                (true, 1) => (crate::gfx::v2(sr[0] + sr[2], 0.0), crate::gfx::v2(sr[0], 0.0)),
                (true, 2) => (crate::gfx::v2(sr[0], 0.0), crate::gfx::v2(sr[0] + sr[2], 0.0)),
                _ => (crate::gfx::v2(0.0, sr[1]), crate::gfx::v2(0.0, sr[1] + sr[3])),
            };
            let w = |a: f32| [1.0, 1.0, 1.0, a * shown];
            if lens {
                // Highlights at opposite edges and a quiet middle approximate curved glass.
                let k = |c: Rgba| [c[0], c[1], c[2], c[3] * shown];
                g.fill_gradient(&body, from, to, &[(0.0, w(76.0 / 255.0)), (0.22, w(12.0 / 255.0)), (0.48, w(0.0)), (0.76, k([0.0, 0.0, 0.0, 24.0 / 255.0])), (1.0, w(48.0 / 255.0))]);
            }
            let sheen = tk.sheen[lk.pair];
            if sheen > 0.0 && !st.high_contrast {
                // Light falling on the glass from above, gone by the middle (a fifth on a lens).
                g.fill_gradient(&body, from, to, &[(0.0, w(sheen)), (if lens { 0.22 } else { 0.55 }, w(0.0))]);
            }
        }
        let rim_light = tk.rim[lk.pair];
        let lit_rim = rim_light.iter().any(|a| *a > 0.0);
        // Two hairlines, like the Mac's: a dark one outside (the shelf holds its shape on light
        // wallpaper) and a light one inside (the glass edge catching the light).
        if lit_rim && !st.high_contrast {
            // Muelle's rim: one pixel of glass edge, brightest at the corners it is lit from.
            let px = 1.0 / d.scale;
            if let Some(rim) = super::rrect_path(g, 1.0, sr[0] + px / 2.0, sr[1] + px / 2.0, sr[2] - px, sr[3] - px, (radius - px / 2.0).max(0.0)) {
                let stops: Vec<(f32, Rgba)> = [0.0, 0.35, 0.65, 1.0].into_iter().zip(rim_light).map(|(at, a)| (at, [1.0, 1.0, 1.0, a * shown])).collect();
                g.stroke_linear(&rim, px, crate::gfx::v2(sr[0], sr[1]), crate::gfx::v2(sr[0] + sr[2], sr[1] + sr[3]), &stops);
            }
        } else if st.high_contrast {
            g.stroke_rrect(sr[0] + 0.5, sr[1] + 0.5, sr[2] - 1.0, sr[3] - 1.0, radius - 0.5, 1.0, hex(0xFFFFFF, shown));
        } else {
            g.stroke_rrect(sr[0] - 0.25, sr[1] - 0.25, sr[2] + 0.5, sr[3] + 0.5, radius + 0.25, 0.5, hex(0x000000, tk.outline * shown));
            let hi = (if lk.dark_ink { 0.40 } else { 0.16 } * tk.highlight).min(1.0);
            g.stroke_rrect(sr[0] + 0.75, sr[1] + 0.75, sr[2] - 1.5, sr[3] - 1.5, (radius - 0.75).max(0.0), 0.5, hex(0xFFFFFF, hi * shown));
        }
    }
    let t = l.t;
    let mono = tk.mono;
    // Lens: icons overlap, so the bigger ones are drawn last (on top).
    let mut order: Vec<usize> = (0..d.slots.len()).collect();
    if cfg.mag_style == 3 {
        order.sort_by(|&x, &y| l.s[x].total_cmp(&l.s[y]));
    }
    for i in order {
        let slot = &d.slots[i];
        let a = d.fx_appear(&slot.key) * shown;
        if a < 0.003 {
            continue;
        }
        let cx = l.x[i] + l.w[i] / 2.0;
        match slot.kind {
            SlotKind::Spacer(_) => {}
            SlotKind::Separator => {
                let r = d.rect(cx - 0.5, l.icon_base() + t * 0.1, 1.0, t * 0.8);
                g.fill_rect(r[0], r[1], r[2], r[3], ink(if st.high_contrast { 0.8 } else { 0.22 } * a));
            }
            _ => {
                let size = t * l.s[i];
                let ghost = l.ghost.filter(|g| g.i == i);
                // The dragged tile leaves its gap in the row and is drawn at the pointer (below);
                // one removed in a poof leaves only its closing gap.
                if ghost.is_none() && !d.fx_gone(&slot.key) {
                    // The icon grows from its resting place: its margin in the cell scales with it.
                    let art = l.icon * l.s[i] * (0.6 + 0.4 * d.fx_appear(&slot.key));
                    let c0 = l.icon_base() + l.lift[i] + (t - l.icon) / 2.0 * l.s[i] + (l.icon * l.s[i] - art) / 2.0;
                    let mut r = d.rect(cx - art / 2.0, c0, art, art);
                    if l.off.abs() < 0.3 && l.lift[i].abs() < 0.01 {
                        r = sharp(r, d.scale, l.s[i]);
                    }
                    let dim = if cfg.dim_minimized && slot.minimized { 0.55 } else { 1.0 };
                    let glow = l.glow.get(i).copied().unwrap_or(0.0);
                    if glow > 0.01 {
                        // Glow-pulse bounce (Calm): light swells behind the icon instead of a hop.
                        g.alpha.set(a);
                        g.blurred(art * 0.22, || g.fill_rrect(r[0], r[1], r[2], r[3], art * 0.3, hex(0xFFFFFF, 0.75 * glow)));
                        g.alpha.set(1.0);
                    }
                    if tk.icon_shadow > 0.0 {
                        // Shelf-less themes: a soft shadow under each icon so it holds on any wallpaper.
                        g.alpha.set(a * dim);
                        g.blurred(art * 0.08, || g.fill_rrect(r[0] + art * 0.06, r[1] - art * 0.04, r[2] - art * 0.12, r[3], art * 0.22, hex(0x000000, tk.icon_shadow)));
                        g.alpha.set(1.0);
                    }
                    if slot.kind == SlotKind::Window {
                        // A minimized window: DWM draws its live thumbnail over this tile (see
                        // `sync_window_thumbs`); a soft backing, and its app's icon at the corner.
                        g.fill_rrect(r[0], r[1], r[2], r[3], art * 0.14, hex(0xFFFFFF, 0.08 * a));
                        let b = art * 0.38;
                        icon(d, slot, thumbs, mono, [r[0] + r[2] - b * 0.8, r[1] + r[3] - b * 0.8, b, b], a);
                    } else {
                        icon(d, slot, thumbs, mono, r, a * dim);
                    }
                    // Pressed: the Mac darkens the icon rather than fading it.
                    let press = d.fx_press(&slot.key);
                    if press > 0.01 {
                        g.fill_rrect(r[0], r[1], r[2], r[3], art * 0.22, hex(0x000000, 0.35 * press * a));
                    }
                    if d.drop_target == Some(i) {
                        // A file dragged over a tile that takes it: a soft highlight.
                        g.fill_rrect(r[0] - 3.0, r[1] - 3.0, r[2] + 6.0, r[3] + 6.0, art * 0.26, hex(0xFFFFFF, 0.22 * a));
                    }
                    if focus == Some(slot.key.as_str()) {
                        let fw = if st.high_contrast { 2.5 } else { 2.0 };
                        g.stroke_rrect(r[0] - 4.0, r[1] - 4.0, r[2] + 8.0, r[3] + 8.0, art * 0.28, fw, [BLUE[0], BLUE[1], BLUE[2], a]);
                    }
                    if let Some(p) = crate::dock::taskband::progress_of(&slot.windows) {
                        // The app's taskbar progress bar, across the foot of its icon (as on the Mac).
                        use crate::dock::taskband::State;
                        let (bw, bh) = (r[2] * 0.8, (art * 0.11).clamp(4.0, 8.0));
                        let (bx, by) = (r[0] + (r[2] - bw) / 2.0, r[1] + r[3] - bh - art * 0.06);
                        g.fill_rrect(bx, by, bw, bh, bh / 2.0, hex(0x000000, 0.45 * a));
                        let (fill, from, frac) = match p.state {
                            State::Normal => (BLUE, 0.0, p.fraction),
                            State::Paused => (ORANGE, 0.0, p.fraction),
                            State::Error => (RED, 0.0, 1.0),
                            // Busy with no fraction: a third of the bar sweeps back and forth.
                            State::Indeterminate => (BLUE, crate::dock::taskband::sweep() * 0.65, 0.35),
                        };
                        g.fill_rrect(bx + bw * from, by, (bw * frac.clamp(0.0, 1.0)).max(bh), bh, bh / 2.0, [fill[0], fill[1], fill[2], fill[3] * a]);
                    }
                    if let Some(img) = crate::dock::taskband::overlay_of(&slot.windows) {
                        // The app's taskbar overlay (an unread dot or count), at the icon's foot as on
                        // the taskbar, on a small disc so it reads on any icon.
                        let s = (art * 0.4).clamp(12.0, 24.0);
                        let (ox, oy) = (r[0] + r[2] - s * 0.85, r[1] + r[3] - s * 0.85);
                        g.circle(ox + s / 2.0, oy + s / 2.0, s * 0.56, hex(0x000000, 0.35 * a));
                        g.image(&img, ox, oy, s, s, 0.0, a);
                    }
                    if cfg.badges && slot.badge > 0 {
                        let txt = if slot.badge > 99 { "99+".to_string() } else { slot.badge.to_string() };
                        let bh = (art * 0.36).clamp(12.0, 20.0);
                        let fs = bh * 0.68;
                        let bw = (g.measure(&txt, fs, BOLD) + bh * 0.6).max(bh);
                        let (bx, by) = (r[0] + r[2] - bw * 0.75, r[1] - bh * 0.25);
                        g.fill_rrect(bx, by, bw, bh, bh / 2.0, [RED[0], RED[1], RED[2], a]);
                        g.text(&txt, bx, by, bw, bh, fs, BOLD, Align::Center, [1.0, 1.0, 1.0, a]);
                    }
                }
                let dot = d.fx_dot(&slot.key);
                if cfg.dots && dot > 0.01 && tk.indicator != Indicator::None {
                    let c = if attention.contains(&slot.key) {
                        ORANGE
                    } else if let (Some(p), false) = (tk.dot, st.high_contrast) {
                        let c = p[lk.pair];
                        [c[0], c[1], c[2], c[3] * if slot.minimized { 0.5 } else { 1.0 }]
                    } else {
                        ink(if slot.minimized { 0.4 } else if st.high_contrast { 1.0 } else { 0.8 })
                    };
                    indicator(d, tk, cx, l.gap + l.off + t * l.pad / 2.0, size, dot, [c[0], c[1], c[2], c[3] * a]);
                }
            }
        }
    }
    // Where dropped files would be added: a thin bar in the gap.
    if let Some(m) = d.drop_marker.filter(|_| shown > 0.5) {
        let r = d.rect(m - 1.5, l.icon_base() + t * 0.1, 3.0, t * 0.8);
        g.fill_rrect(r[0], r[1], r[2], r[3], 1.5, ink(0.7));
    }
    // The tile being dragged, at the pointer (faded with a "Remove" tag once it would go).
    if let Some(gh) = l.ghost {
        if let Some(slot) = d.slots.get(gh.i) {
            let art = l.icon * 1.08;
            let r = d.rect(gh.m - art / 2.0, gh.c - art / 2.0, art, art);
            let op = if gh.remove { 0.5 } else { 0.95 };
            if slot.icon_like() {
                icon(d, slot, thumbs, mono, r, op);
            } else {
                g.fill_rrect(r[0] + r[2] * 0.45, r[1], r[2] * 0.1, r[3], 1.0, hex(0xFFFFFF, 0.5));
            }
            if gh.remove {
                let (tw, th) = (g.measure("Remove", 12.0, SEMIBOLD) + 18.0, 22.0);
                let (lx, ly) = (r[0] + r[2] / 2.0 - tw / 2.0, r[1] - th - 6.0);
                g.fill_rrect(lx, ly, tw, th, th / 2.0, hex(0x1C1C1E, 0.92));
                g.text("Remove", lx, ly, tw, th, 12.0, SEMIBOLD, Align::Center, WHITE);
            }
        }
    }
    // Poofs: a small cloud of puffs that swell and fade where a tile was dropped off the dock.
    for p in &d.poofs {
        let k = (p.start.elapsed().as_secs_f32() / 0.42).clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - k) * (1.0 - k);
        for n in 0..7 {
            let ang = n as f32 * std::f32::consts::TAU / 7.0 + 0.4;
            let dist = p.size * (0.12 + 0.38 * ease);
            let rad = p.size * (0.16 + 0.14 * ease) * if n % 2 == 0 { 1.0 } else { 0.8 };
            g.circle(p.x + ang.cos() * dist, p.y + ang.sin() * dist, rad, hex(0xF2F2F7, 0.85 * (1.0 - k)));
        }
        g.circle(p.x, p.y, p.size * 0.3 * (1.0 - ease * 0.6), hex(0xFFFFFF, 0.9 * (1.0 - k)));
    }
    // Hover label: above the magnified icon (beside it on the left / right edges), in the
    // material's colours like the Mac's.
    let la = d.label.value.clamp(0.0, 1.0) * shown;
    if la > 0.003 {
        if let Some(i) = d.hot.as_ref().and_then(|k| d.slots.iter().position(|s| &s.key == k)) {
            let name = &d.slots[i].name;
            let (tw, th) = (g.measure(name, 13.0, MEDIUM) + 22.0, 26.0);
            let cx = l.x[i] + l.w[i] / 2.0;
            let top = l.icon_base() + t * l.s[i] * 0.93 + l.lift[i] + 10.0 - 4.0 * (1.0 - la);
            let (lx, ly) = match d.edge {
                1 => (top, cx - th / 2.0),
                2 => (d.w - top - tw, cx - th / 2.0),
                _ => ((cx - tw / 2.0).clamp(4.0, d.w - tw - 4.0), d.h - top - th),
            };
            let (bg, fg) = if lk.dark_ink { (hex(0xF2F2F4, 0.94), hex(0x1D1D1F, 1.0)) } else { (hex(0x2C2C2E, 0.94), WHITE) };
            g.alpha.set(la);
            g.blurred(6.0, || g.fill_rrect(lx, ly + 2.0, tw, th, 7.0, hex(0x000000, 0.18)));
            g.fill_rrect(lx, ly, tw, th, 7.0, bg);
            g.stroke_rrect(lx + 0.25, ly + 0.25, tw - 0.5, th - 0.5, 7.0, 0.5, hex(if lk.dark_ink { 0x000000 } else { 0xFFFFFF }, 0.12));
            g.text(name, lx, ly, tw, th, 13.0, MEDIUM, Align::Center, fg);
            g.alpha.set(1.0);
        }
    }
    g.end().is_ok()
}

/// An icon's square on whole pixels while it rests (off them its edges blur, and no two icons
/// alike), easing to its free place and size over the first tenth of its growth `s`.
fn sharp(r: [f32; 4], scale: f32, s: f32) -> [f32; 4] {
    let k = (1.0 - (s - 1.0).abs() * 10.0).max(0.0);
    let whole = |v: f32| (v * scale).round() / scale;
    let side = whole(r[2]);
    let at = [whole(r[0] + (r[2] - side) / 2.0), whole(r[1] + (r[3] - side) / 2.0), side, side];
    std::array::from_fn(|i| r[i] + (at[i] - r[i]) * k)
}

/// The running indicator under an icon, centred at (`cx`, `c`) along / across the edge.
fn indicator(d: &Dock, tk: &Tokens, cx: f32, c: f32, size: f32, k: f32, col: Rgba) {
    let g = &d.gfx;
    let s = tk.indicator_size;
    let k = k.min(1.2);
    match tk.indicator {
        Indicator::Dot => {
            let p = d.rect(cx, c, 0.0, 0.0);
            g.circle(p[0], p[1], s / 2.0 * k, col);
        }
        Indicator::Bar | Indicator::Underline => {
            // A short pill (Bar) or the icon's width (Underline), hugging the screen edge side.
            let len = if tk.indicator == Indicator::Bar { size * 0.32 } else { size * 0.8 } * k;
            let r = d.rect(cx - len / 2.0, c - s / 2.0, len, s);
            g.fill_rrect(r[0], r[1], r[2], r[3], s / 2.0, col);
        }
        Indicator::Glow => {
            let p = d.rect(cx, c, 0.0, 0.0);
            g.blurred(s * 1.5, || g.circle(p[0], p[1], s * 1.4 * k, [col[0], col[1], col[2], col[3] * 0.7]));
            g.circle(p[0], p[1], s / 2.0 * k, col);
        }
        Indicator::None => {}
    }
}

thread_local! {
    /// The Mono theme's icons: each tinted once (keyed by its thumbnail key, and its pixels: the
    /// Recycle Bin's icon changes).
    static MONO: std::cell::RefCell<HashMap<(u64, usize), Image>> = std::cell::RefCell::new(HashMap::new());
}

/// One icon in `r` (DIPs), from its pixels (high-quality cubic downscale), else a tile
/// with the name's initial while the icon loads. `mono`: in one accent tint (the Mono theme).
fn icon(d: &Dock, slot: &Slot, thumbs: &HashMap<u64, Image>, mono: bool, r: [f32; 4], op: f32) {
    let g = &d.gfx;
    if slot.kind == SlotKind::Group {
        group_tile(d, slot, thumbs, r, op);
        return;
    }
    if slot.live > 0 {
        live_tile(d, slot.live, r, op);
        return;
    }
    let key = icon_key(&slot.icon);
    let Some(img) = thumbs.get(&key) else {
        g.fill_rrect(r[0], r[1], r[2], r[3], r[2] * 0.22, hex(0xFFFFFF, 0.18 * op));
        let ch: String = slot.name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
        g.text(&ch, r[0], r[1] + r[3] * 0.25, r[2], r[3] * 0.5, r[2] * 0.42, SEMIBOLD, Align::Center, hex(0xFFFFFF, 0.85 * op));
        return;
    };
    if !mono {
        g.image(img, r[0], r[1], r[2], r[3], 0.0, op);
        return;
    }
    MONO.with(|m| {
        let mut m = m.borrow_mut();
        if m.len() > 240 {
            m.clear();
        }
        let tinted = m.entry((key, img.px.as_ptr() as usize)).or_insert_with(|| Image::new(img.w, img.h, mono_px(&img.px, theme::accent())));
        g.image(tinted, r[0], r[1], r[2], r[3], 0.0, op);
    });
}

/// Premultiplied BGRA pixels with their brightness mapped onto a ramp of `accent`. Done once per
/// icon and cached by the caller, so it costs nothing per frame.
fn mono_px(px: &[u8], accent: [f32; 3]) -> Vec<u8> {
    let mut out = px.to_vec();
    for p in out.as_chunks_mut::<4>().0 {
        let a = p[3] as f32 / 255.0;
        if a <= 0.0 {
            continue;
        }
        // Premultiplied BGRA → straight RGB.
        let c = [p[2] as f32 / 255.0 / a, p[1] as f32 / 255.0 / a, p[0] as f32 / 255.0 / a].map(|v| v.clamp(0.0, 1.0));
        let l = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
        let rgb = [0, 1, 2].map(|k| accent[k] * (0.35 + 0.65 * l) + (1.0 - accent[k]) * 0.55 * l * l);
        for (k, ch) in [2usize, 1, 0].into_iter().enumerate() {
            p[ch] = (rgb[k].clamp(0.0, 1.0) * a * 255.0).round() as u8;
        }
    }
    out
}

/// A group: its first four apps in a 2 × 2 grid on a soft plate.
fn group_tile(d: &Dock, slot: &Slot, thumbs: &HashMap<u64, Image>, r: [f32; 4], op: f32) {
    let g = &d.gfx;
    let side = r[2];
    g.fill_rrect(r[0], r[1], side, side, side * 0.22, hex(0x000000, 0.20 * op));
    g.stroke_rrect(r[0] + 0.5, r[1] + 0.5, side - 1.0, side - 1.0, side * 0.22, 1.0, hex(0xFFFFFF, 0.28 * op));
    let (cell, gap) = (side * 0.36, side * 0.07);
    let m = (side - 2.0 * cell - gap) / 2.0;
    for (n, mem) in slot.members.iter().take(4).enumerate() {
        let (x, y) = (r[0] + m + (n % 2) as f32 * (cell + gap), r[1] + m + (n / 2) as f32 * (cell + gap));
        match thumbs.get(&icon_key(&mem.icon)) {
            Some(img) => g.image(img, x, y, cell, cell, 0.0, op),
            None => g.fill_rrect(x, y, cell, cell, cell * 0.22, hex(0xFFFFFF, 0.25 * op)),
        }
    }
}

fn local_time() -> windows::Win32::Foundation::SYSTEMTIME {
    unsafe { windows::Win32::System::SystemInformation::GetLocalTime() }
}

/// Live tiles: Calendar as a page with today's weekday and date, Clock as a face with the time.
fn live_tile(d: &Dock, kind: u8, r: [f32; 4], op: f32) {
    let g = &d.gfx;
    let side = r[2];
    let now = local_time();
    let white = hex(0xFFFFFF, op);
    let ink = hex(0x1D1D1F, op);
    if kind == 3 {
        // The Start button: Windows 11's logo on its own, as the other icons stand: four square
        // panes, a thin gap between them, one light-to-deep blue gradient across all four. As big as
        // the other square icons (see `normalize_icon`).
        let logo = side * 0.85;
        let gap = logo * 0.045;
        let pane = (logo - gap) / 2.0;
        let (x0, y0) = (r[0] + (side - logo) / 2.0, r[1] + (side - logo) / 2.0);
        let (from, to) = (crate::gfx::v2(x0, y0), crate::gfx::v2(x0 + logo, y0 + logo));
        let stops = [(0.0, hex(0x5FD0FF, op)), (0.55, hex(0x1A8CF0, op)), (1.0, hex(0x0059C6, op))];
        for (dx, dy) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
            if let Some(p) = super::rrect_path(g, 1.0, x0 + dx * (pane + gap), y0 + dy * (pane + gap), pane, pane, pane * 0.04) {
                g.fill_gradient(&p, from, to, &stops);
            }
        }
        return;
    }
    if kind == 1 {
        const DAYS: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];
        g.fill_rrect(r[0], r[1], side, side, side * 0.22, white);
        g.stroke_rrect(r[0] + 0.5, r[1] + 0.5, side - 1.0, side - 1.0, side * 0.22, 1.0, hex(0x000000, 0.10 * op));
        let day = DAYS[(now.wDayOfWeek as usize).min(6)];
        g.text(day, r[0], r[1] + side * 0.08, side, side * 0.22, side * 0.17, BOLD, Align::Center, [RED[0], RED[1], RED[2], op]);
        g.text(&now.wDay.to_string(), r[0], r[1] + side * 0.27, side, side * 0.62, side * 0.5, MEDIUM, Align::Center, ink);
    } else {
        let (cx, cy, rad) = (r[0] + side / 2.0, r[1] + side / 2.0, side / 2.0);
        g.circle(cx, cy, rad, hex(0x1C1C1E, op));
        g.circle(cx, cy, rad * 0.9, white);
        for h in 0..12 {
            let a = h as f32 * std::f32::consts::TAU / 12.0;
            let (s, c) = a.sin_cos();
            let (r0, r1) = (rad * if h % 3 == 0 { 0.68 } else { 0.74 }, rad * 0.82);
            g.line(cx + s * r0, cy - c * r0, cx + s * r1, cy - c * r1, (side * 0.025).max(1.0), ink);
        }
        let mins = now.wMinute as f32 + now.wSecond as f32 / 60.0;
        let hours = (now.wHour % 12) as f32 + mins / 60.0;
        for (frac, len, w) in [(hours / 12.0, 0.45, 0.06), (mins / 60.0, 0.66, 0.04)] {
            let (s, c) = (frac * std::f32::consts::TAU).sin_cos();
            g.line(cx, cy, cx + s * rad * len, cy - c * rad * len, (side * w).max(1.2), ink);
        }
        g.circle(cx, cy, side * 0.04, [ORANGE[0], ORANGE[1], ORANGE[2], op]);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn resting_icons_sit_on_whole_pixels() {
        for (x, scale) in [(10.3f32, 1.0f32), (97.77, 1.5), (4.1, 1.25)] {
            let r = super::sharp([x, 7.36, 41.28, 41.28], scale, 1.0);
            assert!(r.iter().all(|v| (v * scale - (v * scale).round()).abs() < 1e-3), "{r:?} at {scale}");
            assert!((r[0] - x).abs() * scale < 1.01 && r[2] == r[3]);
            let grown = [x, 7.36, 50.0, 50.0];
            assert_eq!(super::sharp(grown, scale, 1.2), grown, "free while magnified");
        }
    }

    /// One straight-colour RGBA pixel → premultiplied BGRA.
    fn px(c: [u8; 4]) -> Vec<u8> {
        let a = c[3] as f32 / 255.0;
        vec![(c[2] as f32 * a) as u8, (c[1] as f32 * a) as u8, (c[0] as f32 * a) as u8, c[3]]
    }

    #[test]
    fn mono_tints_by_brightness_and_keeps_alpha() {
        let accent = [0.0, 0.47, 0.84];
        // Two different hues of equal brightness come out the same colour.
        let a = super::mono_px(&px([200, 0, 0, 255]), accent);
        let g_eq: f32 = 0.2126 * 200.0 / 0.7152; // green as bright as that red
        let b = super::mono_px(&px([0, g_eq.round() as u8, 0, 255]), accent);
        assert!(a.iter().zip(&b).all(|(x, y)| x.abs_diff(*y) <= 2), "{a:?} vs {b:?}");
        assert_eq!(a[3], 255);
        // Transparent pixels stay transparent.
        assert_eq!(super::mono_px(&[0, 0, 0, 0], accent), vec![0, 0, 0, 0]);
    }
}
