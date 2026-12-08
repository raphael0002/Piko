//! What a custom title bar looks like and where everything on it goes. No Win32 here: the
//! presets, the user's overrides, the layout, hit-testing, which windows qualify, and a frame of
//! the bar as a short list of drawing steps (`paint`) that the engine hands to Direct2D.
//!
//! Ideas and preset colours from Muelle+ (`crates/muelle-core/src/titlebar.rs`; MIT,
//! © 2026 Muelle contributors — see THIRD_PARTY_NOTICES.md).
//!
//! Buttons are listed from the window's outer edge inward, so a preset flipped to the other side
//! keeps Close at the edge (left on the Mac, right on Windows and Linux).

use crate::gfx::{hex, Rgba};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    Close,
    Minimize,
    /// Maximize, or restore a maximized window.
    Zoom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Circle,
    /// A rounded square, like an app icon.
    Squircle,
    /// Wider than tall, round ends.
    Pill,
    Square,
}

/// When the symbols inside the buttons show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyphs {
    Never,
    /// While the pointer is over the button group, as on the Mac.
    Hover,
    Always,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitleAlign {
    Left,
    Center,
    Hidden,
}

/// The Mac's ×, − and corner triangles, or Linux's ×, − and a square.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlyphSet {
    Mac,
    Symbols,
}

/// Preset names, in the order Settings lists them (the stored index).
pub const PRESETS: [&str; 7] = ["macOS", "Graphite", "Ubuntu", "GNOME", "Pills", "Neon", "Minimal"];

const TRANSPARENT: Rgba = [0.0; 4];

/// One button's colours.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paint {
    pub fill: Rgba,
    /// Fill while the pointer is on this button.
    pub hover: Rgba,
    /// Thin outline; transparent for none.
    pub ring: Rgba,
    pub glyph: Rgba,
}

const fn solid(fill: Rgba, hover: Rgba, glyph: Rgba) -> Paint {
    Paint { fill, hover, ring: TRANSPARENT, glyph }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub close: Paint,
    pub minimize: Paint,
    pub zoom: Paint,
    /// All three buttons of a window in the background.
    pub inactive: Paint,
    /// `None` keeps the window's own caption colour.
    pub bar: Option<Rgba>,
    pub title: Rgba,
    pub title_inactive: Rgba,
}

impl Palette {
    fn button(&self, a: Action) -> Paint {
        match a {
            Action::Close => self.close,
            Action::Minimize => self.minimize,
            Action::Zoom => self.zoom,
        }
    }

    const fn same(self, p: Paint) -> Self {
        Self { close: p, minimize: p, zoom: p, ..self }
    }
}

/// Everything about a bar's look, in DIPs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub shape: Shape,
    /// Button height (and width, except pills).
    pub size: f32,
    pub gap: f32,
    /// From the window's edge to the first button.
    pub margin: f32,
    pub side: Side,
    pub glyphs: Glyphs,
    pub glyph_set: GlyphSet,
    pub title: TitleAlign,
    /// Paint the whole caption even with the buttons on the right.
    pub paint_bar: bool,
    pub light: Palette,
    pub dark: Palette,
}

/// The user's changes to a preset; `None` keeps the preset's choice.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Custom {
    pub side: Option<Side>,
    pub shape: Option<Shape>,
    pub size: Option<f32>,
    pub glyphs: Option<Glyphs>,
    pub title: Option<TitleAlign>,
    /// Light and dark bar colours.
    pub bar: Option<(Rgba, Rgba)>,
}

const MAC_LIGHT: Palette = Palette {
    close: solid(hex(0xFF5F57, 1.0), hex(0xFF5F57, 1.0), hex(0x4D0000, 1.0)),
    minimize: solid(hex(0xFEBC2E, 1.0), hex(0xFEBC2E, 1.0), hex(0x995700, 1.0)),
    zoom: solid(hex(0x28C840, 1.0), hex(0x28C840, 1.0), hex(0x006500, 1.0)),
    inactive: solid(hex(0xDCDCDC, 1.0), hex(0xDCDCDC, 1.0), hex(0x8C8C8C, 1.0)),
    bar: Some(hex(0xEDEBED, 1.0)),
    title: hex(0x3C3C3C, 1.0),
    title_inactive: hex(0xA5A5A5, 1.0),
};

const MAC_DARK: Palette = Palette {
    inactive: solid(hex(0x4E4E52, 1.0), hex(0x4E4E52, 1.0), hex(0x9A9A9A, 1.0)),
    bar: Some(hex(0x2C2B2F, 1.0)),
    title: hex(0xDFDFDF, 1.0),
    title_inactive: hex(0x7D7D80, 1.0),
    ..MAC_LIGHT
};

const MAC: Style = Style {
    shape: Shape::Circle,
    size: 12.0,
    gap: 8.0,
    margin: 12.0,
    side: Side::Left,
    glyphs: Glyphs::Hover,
    glyph_set: GlyphSet::Mac,
    title: TitleAlign::Center,
    paint_bar: true,
    light: MAC_LIGHT,
    dark: MAC_DARK,
};

impl Style {
    /// Preset #`i` of `PRESETS` (out of range: macOS).
    pub fn preset(i: u8) -> Self {
        match i {
            1 => Self {
                light: MAC_LIGHT.same(solid(hex(0x8E8E93, 1.0), hex(0x8E8E93, 1.0), hex(0x3A3A3C, 1.0))),
                dark: MAC_DARK.same(solid(hex(0x98989D, 1.0), hex(0x98989D, 1.0), hex(0x2C2C2E, 1.0))),
                ..MAC
            },
            2 => {
                // Ubuntu's Yaru: plain minimize and maximize, an orange close, the window's own bar.
                let close = solid(hex(0xE95420, 1.0), hex(0xF0703F, 1.0), hex(0xFFFFFF, 1.0));
                let plain = |hover: Rgba, glyph: Rgba| solid(TRANSPARENT, hover, glyph);
                Self {
                    size: 20.0,
                    gap: 6.0,
                    margin: 8.0,
                    side: Side::Right,
                    glyphs: Glyphs::Always,
                    glyph_set: GlyphSet::Symbols,
                    title: TitleAlign::Left,
                    paint_bar: false,
                    light: Palette { close, minimize: plain(hex(0, 0.12), hex(0x3D3D3D, 1.0)), zoom: plain(hex(0, 0.12), hex(0x3D3D3D, 1.0)), inactive: plain(hex(0, 0.08), hex(0x9A9A9A, 1.0)), bar: None, title: hex(0x3D3D3D, 1.0), title_inactive: hex(0x9A9A9A, 1.0) },
                    dark: Palette { close, minimize: plain(hex(0xFFFFFF, 0.16), hex(0xF2F2F2, 1.0)), zoom: plain(hex(0xFFFFFF, 0.16), hex(0xF2F2F2, 1.0)), inactive: plain(hex(0xFFFFFF, 0.1), hex(0x8C8C8C, 1.0)), bar: None, title: hex(0xF2F2F2, 1.0), title_inactive: hex(0x8C8C8C, 1.0) },
                    ..MAC
                }
            }
            3 => {
                // GNOME's Adwaita: tinted round buttons on the right, its own bar colour.
                let light = solid(hex(0, 0.08), hex(0, 0.16), hex(0x2E3436, 1.0));
                let dark = solid(hex(0xFFFFFF, 0.1), hex(0xFFFFFF, 0.18), hex(0xFFFFFF, 1.0));
                Self {
                    size: 20.0,
                    gap: 8.0,
                    margin: 8.0,
                    side: Side::Right,
                    glyphs: Glyphs::Always,
                    glyph_set: GlyphSet::Symbols,
                    light: Palette { inactive: Paint { glyph: hex(0x929595, 1.0), ..light }, bar: Some(hex(0xEBEBEB, 1.0)), title: hex(0x2E3436, 1.0), title_inactive: hex(0x929595, 1.0), ..MAC_LIGHT.same(light) },
                    dark: Palette { inactive: Paint { glyph: hex(0x919191, 1.0), ..dark }, bar: Some(hex(0x303030, 1.0)), title: hex(0xFFFFFF, 1.0), title_inactive: hex(0x919191, 1.0), ..MAC_DARK.same(dark) },
                    ..MAC
                }
            }
            4 => Self { shape: Shape::Pill, size: 10.0, gap: 6.0, glyphs: Glyphs::Never, ..MAC },
            5 => {
                let neon = |c: u32| Paint { fill: hex(c, 0.16), hover: hex(c, 0.36), ring: hex(c, 1.0), glyph: hex(c, 1.0) };
                let p = Palette {
                    close: neon(0xFF3B6B),
                    minimize: neon(0xFFD23F),
                    zoom: neon(0x3BFFB0),
                    inactive: Paint { fill: TRANSPARENT, hover: TRANSPARENT, ring: hex(0x5A5A72, 1.0), glyph: hex(0x5A5A72, 1.0) },
                    bar: Some(hex(0x12121A, 1.0)),
                    title: hex(0xE6E6FF, 1.0),
                    title_inactive: hex(0x6E6E8A, 1.0),
                };
                Self { shape: Shape::Squircle, light: p, dark: p, ..MAC }
            }
            6 => {
                let light = solid(hex(0xC7C7CC, 1.0), hex(0xA1A1A6, 1.0), hex(0x48484A, 1.0));
                let dark = solid(hex(0x5A5A5E, 1.0), hex(0x7C7C80, 1.0), hex(0xE5E5EA, 1.0));
                Self { size: 11.0, light: Palette { inactive: light, ..MAC_LIGHT.same(light) }, dark: Palette { inactive: dark, ..MAC_DARK.same(dark) }, ..MAC }
            }
            _ => MAC,
        }
    }

    pub fn customized(mut self, c: &Custom) -> Self {
        self.side = c.side.unwrap_or(self.side);
        self.shape = c.shape.unwrap_or(self.shape);
        self.size = c.size.map_or(self.size, |s| s.clamp(8.0, 24.0));
        self.glyphs = c.glyphs.unwrap_or(self.glyphs);
        self.title = c.title.unwrap_or(self.title);
        if let Some((l, d)) = c.bar {
            (self.light.bar, self.dark.bar, self.paint_bar) = (Some(l), Some(d), true);
        }
        self
    }

    /// The overlay covers the whole caption when it paints the bar. Buttons on the left must, to
    /// hide the window's own icon and title under them.
    pub fn paints_bar(&self) -> bool {
        self.paint_bar || self.side == Side::Left
    }

    pub fn palette(&self, dark: bool) -> &Palette {
        if dark { &self.dark } else { &self.light }
    }

    fn button_w(&self) -> f32 {
        if self.shape == Shape::Pill { self.size * 1.9 } else { self.size }
    }
}

/// Axis-aligned rectangle in device pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

/// Where the buttons and the title go on a bar `w` × `h` device pixels at `scale`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    /// Left to right on screen.
    pub buttons: [(Action, Rect); 3],
    /// The buttons, the gaps between them and a little slop: the input window, and where hovering
    /// shows the symbols.
    pub cluster: Rect,
    /// Room the title may use.
    pub title: Rect,
    pub scale: f32,
}

const OUTWARD: [Action; 3] = [Action::Close, Action::Minimize, Action::Zoom];

pub fn layout(st: &Style, w: f32, h: f32, scale: f32) -> Layout {
    let (bw, bh, gap, margin) = (st.button_w() * scale, st.size * scale, st.gap * scale, st.margin * scale);
    let y = ((h - bh) / 2.0).round();
    let row = 3.0 * bw + 2.0 * gap;
    let (first, order) = match st.side {
        Side::Left => (margin, OUTWARD),
        Side::Right => (w - margin - row, [OUTWARD[2], OUTWARD[1], OUTWARD[0]]),
    };
    let buttons = [0, 1, 2].map(|i| (order[i], Rect { x: (first + i as f32 * (bw + gap)).round(), y, w: bw, h: bh }));
    let slop = (gap / 2.0).max(3.0 * scale);
    let cluster = Rect { x: (first - slop).max(0.0), y: (y - slop).max(0.0), w: row + 2.0 * slop, h: (bh + 2.0 * slop).min(h) };
    let pad = 10.0 * scale;
    let title = match st.side {
        Side::Left => {
            let x = cluster.x + cluster.w + pad;
            Rect { x, y: 0.0, w: (w - x - pad).max(0.0), h }
        }
        Side::Right => Rect { x: pad, y: 0.0, w: (cluster.x - 2.0 * pad).max(0.0), h },
    };
    Layout { buttons, cluster, title, scale }
}

impl Layout {
    /// The button under (`x`, `y`). Each reaches halfway into the gaps beside it, so no pixel
    /// between two buttons is dead.
    pub fn hit(&self, x: f32, y: f32) -> Option<Action> {
        if !self.cluster.contains(x, y) {
            return None;
        }
        let d = |r: &Rect| (r.x + r.w / 2.0 - x).abs();
        self.buttons.iter().min_by(|a, b| d(&a.1).total_cmp(&d(&b.1))).map(|b| b.0)
    }

    /// Where a title `text_w` wide starts, or `None` (hidden, or no room). A centred title centres
    /// on the whole bar, like the Mac's, but never runs into the buttons.
    pub fn title_x(&self, align: TitleAlign, bar_w: f32, text_w: f32) -> Option<f32> {
        let room = self.title;
        if room.w < 24.0 * self.scale {
            return None;
        }
        let shown = text_w.min(room.w);
        match align {
            TitleAlign::Hidden => None,
            TitleAlign::Left => Some(room.x),
            TitleAlign::Center => Some(((bar_w - shown) / 2.0).clamp(room.x, room.x + room.w - shown).round()),
        }
    }
}

/// What one frame of a bar shows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct State {
    /// The window is in front.
    pub active: bool,
    pub dark: bool,
    pub maximized: bool,
    /// The pointer is over the button group.
    pub in_cluster: bool,
    pub hover: Option<Action>,
    pub pressed: Option<Action>,
    /// Radius of the window's top corners (Windows 11 rounds them), device pixels.
    pub corner: f32,
    /// The window has no minimize box.
    pub no_minimize: bool,
    /// The window has no maximize box (most dialogs).
    pub no_zoom: bool,
}

impl State {
    pub fn enabled(&self, a: Action) -> bool {
        match a {
            Action::Close => true,
            Action::Minimize => !self.no_minimize,
            Action::Zoom => !self.no_zoom,
        }
    }

    /// The bar's colour: the style's, else the window's own caption colour.
    pub fn bar(&self, st: &Style) -> Rgba {
        st.palette(self.dark).bar.unwrap_or(if self.dark { hex(0x202020, 1.0) } else { hex(0xF3F3F3, 1.0) })
    }

    /// Title ink. A bar colour the user picked may need the other ink to stay readable.
    pub fn title(&self, st: &Style) -> Rgba {
        let p = st.palette(self.dark);
        let base = if self.active { p.title } else { p.title_inactive };
        let wants_light = luminance(self.bar(st)) < 0.5;
        if wants_light == (luminance(base) >= 0.5) {
            base
        } else if !self.active {
            hex(0x9A9A9A, 1.0)
        } else if wants_light {
            hex(0xF2F2F2, 1.0)
        } else {
            hex(0x2A2A2A, 1.0)
        }
    }
}

/// Relative luminance (sRGB, WCAG).
pub fn luminance(c: Rgba) -> f32 {
    let lin = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2])
}

fn shade(c: Rgba, by: f32) -> Rgba {
    [c[0] * (1.0 + by), c[1] * (1.0 + by), c[2] * (1.0 + by), c[3]]
}

/// One drawing step, in device pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    /// The bar: a rectangle with its top corners rounded by `radius`.
    Bar { r: Rect, radius: f32, c: Rgba },
    /// A button body (a rounded rectangle), with an optional outline.
    Button { r: Rect, radius: f32, fill: Rgba, ring: Rgba, ring_w: f32 },
    Line { from: (f32, f32), to: (f32, f32), w: f32, c: Rgba },
    Tri { pts: [(f32, f32); 3], c: Rgba },
    /// A square outline centred on `at`, half-size `half`.
    Box { at: (f32, f32), half: f32, w: f32, c: Rgba },
}

/// A frame of the bar, buttons included (the engine draws the title after these).
pub fn paint(st: &Style, lay: &Layout, s: &State, bar_w: f32, bar_h: f32) -> Vec<Op> {
    let mut ops = Vec::with_capacity(12);
    if st.paints_bar() {
        ops.push(Op::Bar { r: Rect { x: 0.0, y: 0.0, w: bar_w, h: bar_h }, radius: s.corner, c: s.bar(st) });
    }
    let p = st.palette(s.dark);
    // Background windows show grey buttons; hovering the group lights them up again.
    let lit = s.active || s.in_cluster;
    let glyphs = match st.glyphs {
        Glyphs::Never => false,
        Glyphs::Always => true,
        Glyphs::Hover => s.in_cluster,
    };
    for (a, r) in lay.buttons {
        let on = s.enabled(a);
        let paint = if lit && on { p.button(a) } else { p.inactive };
        let mut fill = if s.hover == Some(a) && on { paint.hover } else { paint.fill };
        if s.pressed == Some(a) && on {
            fill = if fill[3] == 0.0 { shade(paint.hover, -0.15) } else { shade(fill, -0.18) };
        }
        let half = r.h / 2.0;
        let radius = match st.shape {
            Shape::Circle | Shape::Pill => half,
            Shape::Squircle => half * 0.6,
            Shape::Square => half * 0.25,
        };
        ops.push(Op::Button { r, radius, fill, ring: paint.ring, ring_w: (0.9 * lay.scale).max(1.0) });
        if glyphs && on {
            glyph(&mut ops, st.glyph_set, a, s.maximized, (r.x + r.w / 2.0, r.y + half), r.h, paint.glyph);
        }
    }
    ops
}

fn glyph(ops: &mut Vec<Op>, set: GlyphSet, a: Action, maximized: bool, (cx, cy): (f32, f32), size: f32, c: Rgba) {
    // Linux-style symbols stop growing with the button: a 20 px button holds a ~14 px symbol.
    let unit = if set == GlyphSet::Mac { size } else { size * 0.72 };
    let at = |u: f32, v: f32| (cx + (u - 0.5) * unit, cy + (v - 0.5) * unit);
    let w = (unit * 0.11).max(1.0);
    match (a, set) {
        (Action::Close, _) => {
            ops.push(Op::Line { from: at(0.3, 0.3), to: at(0.7, 0.7), w, c });
            ops.push(Op::Line { from: at(0.7, 0.3), to: at(0.3, 0.7), w, c });
        }
        (Action::Minimize, _) => ops.push(Op::Line { from: at(0.26, 0.5), to: at(0.74, 0.5), w, c }),
        (Action::Zoom, GlyphSet::Mac) if !maximized => {
            ops.push(Op::Tri { pts: [at(0.27, 0.27), at(0.57, 0.27), at(0.27, 0.57)], c });
            ops.push(Op::Tri { pts: [at(0.73, 0.73), at(0.43, 0.73), at(0.73, 0.43)], c });
        }
        (Action::Zoom, GlyphSet::Mac) => {
            // Pointing inward: the window can be made smaller again.
            ops.push(Op::Tri { pts: [at(0.45, 0.45), at(0.45, 0.2), at(0.2, 0.45)], c });
            ops.push(Op::Tri { pts: [at(0.55, 0.55), at(0.55, 0.8), at(0.8, 0.55)], c });
        }
        (Action::Zoom, GlyphSet::Symbols) => {
            let thin = (w * 0.8).max(1.0);
            if maximized {
                ops.push(Op::Box { at: at(0.44, 0.56), half: 0.2 * unit, w: thin, c });
                ops.push(Op::Line { from: at(0.4, 0.25), to: at(0.75, 0.25), w: thin, c });
                ops.push(Op::Line { from: at(0.75, 0.25), to: at(0.75, 0.6), w: thin, c });
            } else {
                ops.push(Op::Box { at: at(0.5, 0.5), half: 0.24 * unit, w: thin, c });
            }
        }
    }
}

// ---------------- which windows get a bar ----------------

/// What the engine knows about a window when deciding whether to decorate it.
#[derive(Clone, Copy, Debug)]
pub struct Candidate<'a> {
    pub style: u32,
    pub ex_style: u32,
    pub class: &'a str,
    /// Program file name, e.g. `charmap.exe`.
    pub exe: &'a str,
    /// From the top of the visible frame to the top of the client area (device pixels): the
    /// height of a caption Windows draws. Apps that draw their own title bar (browsers, Office,
    /// Electron, Windows 11's Explorer, Notepad and Terminal) put their client area at the top.
    pub caption: i32,
    /// Width of Windows' own caption buttons, 0 when there are none.
    pub buttons_w: i32,
    pub scale: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    NotTitled,
    Tool,
    OwnTitleBar,
    Excluded,
}

const WS_CHILD: u32 = 0x4000_0000;
const WS_CAPTION: u32 = 0x00C0_0000;
const WS_SYSMENU: u32 = 0x0008_0000;
const WS_EX_TOOLWINDOW: u32 = 0x80;
const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
const WS_EX_LAYERED: u32 = 0x0008_0000;
const WS_EX_TRANSPARENT: u32 = 0x20;

/// The shell's own surfaces, and UWP frames (they draw their own caption), are never decorated.
const SHELL: [&str; 5] = ["Shell_TrayWnd", "Shell_SecondaryTrayWnd", "Progman", "WorkerW", "ApplicationFrameWindow"];

/// Is `exe` on the exclusion list? Matches with or without ".exe", any case.
pub fn excluded(exe: &str, list: &[String]) -> bool {
    let stem = |s: &str| {
        let s = s.trim().to_ascii_lowercase();
        s.strip_suffix(".exe").map(str::to_string).unwrap_or(s)
    };
    let e = stem(exe);
    !e.is_empty() && list.iter().any(|x| stem(x) == e)
}

pub fn judge(c: &Candidate, list: &[String]) -> Result<(), Skip> {
    if c.style & WS_CHILD != 0 || c.style & WS_CAPTION != WS_CAPTION || c.style & WS_SYSMENU == 0 || SHELL.contains(&c.class) {
        return Err(Skip::NotTitled);
    }
    if c.ex_style & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) != 0 || c.ex_style & (WS_EX_LAYERED | WS_EX_TRANSPARENT) == (WS_EX_LAYERED | WS_EX_TRANSPARENT) {
        return Err(Skip::Tool);
    }
    if excluded(c.exe, list) {
        return Err(Skip::Excluded);
    }
    let (lo, hi) = ((16.0 * c.scale) as i32, (64.0 * c.scale) as i32);
    if c.caption < lo || c.caption > hi || c.buttons_w < (30.0 * c.scale) as i32 {
        return Err(Skip::OwnTitleBar);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mac() -> Style {
        Style::preset(0)
    }

    #[test]
    fn mac_buttons_sit_on_the_left_close_first() {
        let l = layout(&mac(), 800.0, 32.0, 1.0);
        assert_eq!(l.buttons.map(|b| b.0), [Action::Close, Action::Minimize, Action::Zoom]);
        assert_eq!(l.buttons[0].1.x, 12.0);
        assert!(l.title.x > l.cluster.x + l.cluster.w);
    }

    #[test]
    fn flipped_to_the_right_close_stays_at_the_edge() {
        let st = mac().customized(&Custom { side: Some(Side::Right), ..Default::default() });
        let l = layout(&st, 800.0, 32.0, 1.0);
        assert_eq!(l.buttons.map(|b| b.0), [Action::Zoom, Action::Minimize, Action::Close]);
        let close = l.buttons[2].1;
        assert_eq!(close.x + close.w, 800.0 - 12.0);
        assert!(l.title.x + l.title.w <= l.cluster.x);
    }

    #[test]
    fn buttons_centre_vertically_and_scale_with_dpi() {
        let l = layout(&mac(), 800.0, 32.0, 1.0);
        let b = l.buttons[0].1;
        assert_eq!(b.y, 10.0);
        let big = layout(&mac(), 1600.0, 64.0, 2.0);
        assert_eq!(big.buttons[0].1.w, 2.0 * b.w);
        assert_eq!(big.buttons[0].1.x, 2.0 * b.x);
    }

    #[test]
    fn hit_finds_each_button_and_no_dead_pixel_between() {
        let l = layout(&mac(), 800.0, 32.0, 1.0);
        for (a, r) in l.buttons {
            assert_eq!(l.hit(r.x + r.w / 2.0, r.y + r.h / 2.0), Some(a));
        }
        let (a, b) = (l.buttons[0].1, l.buttons[1].1);
        let gap = a.x + a.w + (b.x - a.x - a.w) / 2.0;
        assert!(l.hit(gap - 0.1, 16.0).is_some() && l.hit(gap + 0.1, 16.0).is_some());
        assert_eq!(l.hit(500.0, 16.0), None);
    }

    #[test]
    fn centred_title_centres_on_the_bar_but_avoids_the_buttons() {
        let l = layout(&mac(), 800.0, 32.0, 1.0);
        assert_eq!(l.title_x(TitleAlign::Center, 800.0, 100.0), Some(350.0));
        let x = l.title_x(TitleAlign::Center, 800.0, 760.0).unwrap();
        assert!(x >= l.title.x);
        assert_eq!(l.title_x(TitleAlign::Hidden, 800.0, 100.0), None);
        assert_eq!(layout(&mac(), 90.0, 32.0, 1.0).title_x(TitleAlign::Left, 90.0, 20.0), None, "no room");
    }

    #[test]
    fn left_buttons_always_cover_the_whole_caption() {
        let yaru = Style::preset(2);
        assert!(!yaru.paints_bar());
        assert!(yaru.customized(&Custom { side: Some(Side::Left), ..Default::default() }).paints_bar());
        assert!(yaru.customized(&Custom { bar: Some((hex(0xFFFFFF, 1.0), hex(0, 1.0))), ..Default::default() }).paints_bar());
    }

    #[test]
    fn size_override_is_clamped() {
        assert_eq!(mac().customized(&Custom { size: Some(99.0), ..Default::default() }).size, 24.0);
        assert_eq!(mac().customized(&Custom { size: Some(2.0), ..Default::default() }).size, 8.0);
    }

    fn fills(ops: &[Op]) -> Vec<Rgba> {
        ops.iter().filter_map(|o| if let Op::Button { fill, .. } = o { Some(*fill) } else { None }).collect()
    }

    fn glyph_count(ops: &[Op]) -> usize {
        ops.iter().filter(|o| matches!(o, Op::Line { .. } | Op::Tri { .. } | Op::Box { .. })).count()
    }

    #[test]
    fn active_window_shows_traffic_lights_background_goes_grey_until_hovered() {
        let st = mac();
        let l = layout(&st, 800.0, 32.0, 1.0);
        let active = State { active: true, ..Default::default() };
        assert_eq!(fills(&paint(&st, &l, &active, 800.0, 32.0)), vec![MAC_LIGHT.close.fill, MAC_LIGHT.minimize.fill, MAC_LIGHT.zoom.fill]);
        let back = State::default();
        assert!(fills(&paint(&st, &l, &back, 800.0, 32.0)).iter().all(|f| *f == MAC_LIGHT.inactive.fill));
        let hovered = State { in_cluster: true, ..back };
        assert_eq!(fills(&paint(&st, &l, &hovered, 800.0, 32.0))[0], MAC_LIGHT.close.fill);
    }

    #[test]
    fn mac_symbols_appear_only_on_hover() {
        let st = mac();
        let l = layout(&st, 800.0, 32.0, 1.0);
        let s = State { active: true, ..Default::default() };
        assert_eq!(glyph_count(&paint(&st, &l, &s, 800.0, 32.0)), 0);
        assert_eq!(glyph_count(&paint(&st, &l, &State { in_cluster: true, ..s }, 800.0, 32.0)), 2 + 1 + 2);
        let never = Style::preset(4);
        assert_eq!(glyph_count(&paint(&never, &layout(&never, 800.0, 32.0, 1.0), &State { in_cluster: true, ..s }, 800.0, 32.0)), 0);
    }

    #[test]
    fn a_dialog_greys_out_what_it_lacks() {
        let st = mac();
        let l = layout(&st, 800.0, 32.0, 1.0);
        let s = State { active: true, in_cluster: true, no_minimize: true, no_zoom: true, ..Default::default() };
        let f = fills(&paint(&st, &l, &s, 800.0, 32.0));
        assert_eq!(f, vec![MAC_LIGHT.close.fill, MAC_LIGHT.inactive.fill, MAC_LIGHT.inactive.fill]);
        assert_eq!(glyph_count(&paint(&st, &l, &s, 800.0, 32.0)), 2, "only close keeps its ×");
        assert!(!s.enabled(Action::Zoom) && s.enabled(Action::Close));
    }

    #[test]
    fn pressing_darkens_even_a_transparent_button() {
        let st = Style::preset(2);
        let l = layout(&st, 800.0, 32.0, 1.0);
        let s = State { active: true, pressed: Some(Action::Minimize), hover: Some(Action::Minimize), ..Default::default() };
        let i = l.buttons.iter().position(|b| b.0 == Action::Minimize).unwrap();
        assert!(fills(&paint(&st, &l, &s, 800.0, 32.0))[i][3] > 0.0);
    }

    #[test]
    fn title_ink_contrasts_with_a_custom_bar() {
        let st = mac().customized(&Custom { bar: Some((hex(0x101010, 1.0), hex(0x101010, 1.0))), ..Default::default() });
        let s = State { active: true, ..Default::default() };
        assert!(luminance(s.title(&st)) > 0.5, "light ink on a dark bar the user picked in light mode");
    }

    #[test]
    fn every_preset_has_a_name_and_paints() {
        for i in 0..PRESETS.len() as u8 {
            let st = Style::preset(i);
            for dark in [false, true] {
                let s = State { active: true, dark, in_cluster: true, maximized: true, ..Default::default() };
                assert!(!paint(&st, &layout(&st, 640.0, 30.0, 1.5), &s, 640.0, 30.0).is_empty());
            }
        }
    }

    fn cand() -> Candidate<'static> {
        Candidate { style: WS_CAPTION | WS_SYSMENU, ex_style: 0, class: "Notepad", exe: "charmap.exe", caption: 31, buttons_w: 138, scale: 1.0 }
    }

    #[test]
    fn a_normal_titled_window_qualifies() {
        assert_eq!(judge(&cand(), &[]), Ok(()));
    }

    #[test]
    fn self_drawn_title_bars_tool_windows_and_the_shell_are_skipped() {
        assert_eq!(judge(&Candidate { caption: 0, ..cand() }, &[]), Err(Skip::OwnTitleBar));
        assert_eq!(judge(&Candidate { buttons_w: 0, ..cand() }, &[]), Err(Skip::OwnTitleBar));
        assert_eq!(judge(&Candidate { ex_style: WS_EX_TOOLWINDOW, ..cand() }, &[]), Err(Skip::Tool));
        assert_eq!(judge(&Candidate { style: WS_CAPTION, ..cand() }, &[]), Err(Skip::NotTitled));
        assert_eq!(judge(&Candidate { class: "ApplicationFrameWindow", ..cand() }, &[]), Err(Skip::NotTitled));
    }

    #[test]
    fn exclusions_match_with_or_without_exe_in_any_case() {
        assert_eq!(judge(&cand(), &["CharMap".into()]), Err(Skip::Excluded));
        assert_eq!(judge(&cand(), &[" charmap.EXE ".into()]), Err(Skip::Excluded));
        assert_eq!(judge(&cand(), &["char".into(), String::new()]), Ok(()));
        assert!(!excluded("", &[String::new()]));
    }

    #[test]
    fn caption_limits_scale_with_dpi() {
        assert_eq!(judge(&Candidate { caption: 31, scale: 2.0, buttons_w: 276, ..cand() }, &[]), Err(Skip::OwnTitleBar));
        assert_eq!(judge(&Candidate { caption: 62, scale: 2.0, buttons_w: 276, ..cand() }, &[]), Ok(()));
    }
}
