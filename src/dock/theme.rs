//! The app's themes, as design tokens. A theme styles the whole app: the dock draws with its
//! `Tokens` directly; the menu bar, menus and panels draw with a `Surface` made from them. A theme
//! is a set of token overrides on top of the Apple defaults, so it can never break layout.
//!
//! Themes are built in (`BUILTIN`) or JSON files in `%APPDATA%\Piko\themes\` (schema 2):
//! `{"schema": 2, "name": "...", "tokens": {...}}`. Files are validated: unknown keys are
//! rejected, numbers clamped, colours must be light/dark pairs, and a dot colour that doesn't
//! reach 3:1 against the shelf falls back to the automatic one.

use std::sync::atomic::{AtomicU32, Ordering};

use serde::{Deserialize, Serialize};

use crate::gfx::Rgba;

/// Light and dark variants of one colour (index 0 light, 1 dark).
pub type Pair = [Rgba; 2];

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Indicator {
    Dot,
    Bar,
    Glow,
    Underline,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tokens {
    /// Draw the shelf at all (Minimal floats the icons).
    pub shelf: bool,
    /// How much live frosted glass shows through the shelf (0–1).
    pub glass: f32,
    pub tint: Pair,
    /// Tint from the wallpaper's average colour instead of `tint`.
    pub wallpaper: bool,
    /// Tint from Windows' accent colour instead of `tint`.
    pub accent: bool,
    /// Corner radius as a share of the shelf's depth (0–0.5).
    pub radius: f32,
    /// Shelf padding around the icon cells, in tiles: across the edge, and along it.
    pub pad: f32,
    pub pad_x: f32,
    /// Distance from the screen edge (DIPs).
    pub edge_gap: f32,
    /// The shelf runs the full length of the edge (Taskbar).
    pub full_width: bool,
    pub indicator: Indicator,
    /// Indicator size (DIPs): dot diameter, bar / underline thickness.
    pub indicator_size: f32,
    /// Running indicator colour; None follows the shelf (dark on light glass, light on dark).
    pub dot: Option<Pair>,
    /// Hairline outside the shelf (alpha), and how strong the highlight just inside it is.
    pub outline: f32,
    pub highlight: f32,
    /// Shelf shadow and per-icon shadow (alphas; icon shadow is for shelf-less themes).
    pub shadow: f32,
    pub icon_shadow: f32,
    /// Icons drawn in one tint (Mono).
    pub mono: bool,
    /// Applied once when the theme is chosen, like a preset.
    pub tile: Option<f32>,
    pub magnify: Option<bool>,
    /// Light falling on the glass: white at this alpha at the top, gone by the middle (Muelle);
    /// light and dark.
    pub sheen: [f32; 2],
    /// Glass rim lit along a diagonal: white alphas at 0, 35, 65 and 100 % from the top-left
    /// corner, light and dark. All zero: the two hairlines instead.
    pub rim: [[f32; 4]; 2],
    /// Liquid Glass's lens coating: highlights at opposite edges and a quiet middle, like curved
    /// glass (the sheen then fades by a fifth of the way).
    pub lens: bool,
    /// Shelf shadow softness and drop (DIPs).
    pub shadow_blur: f32,
    pub shadow_y: f32,
}

const WHITE: Rgba = [1.0, 1.0, 1.0, 1.0];
const fn rgba(c: u32, a: f32) -> Rgba {
    [((c >> 16) & 0xff) as f32 / 255.0, ((c >> 8) & 0xff) as f32 / 255.0, (c & 0xff) as f32 / 255.0, a]
}

/// The Apple look: light or dark frosted shelf, hairline edge, small dots under open apps.
pub const APPLE: Tokens = Tokens {
    shelf: true,
    glass: 1.0,
    tint: [[1.0, 1.0, 1.0, 0.20], [0.10, 0.10, 0.11, 0.52]],
    wallpaper: false,
    accent: false,
    radius: 0.27,
    pad: 0.2,
    pad_x: 0.2,
    edge_gap: 6.0,
    full_width: false,
    indicator: Indicator::Dot,
    indicator_size: 4.0,
    dot: None,
    outline: 0.14,
    highlight: 1.0,
    shadow: 0.14,
    icon_shadow: 0.0,
    mono: false,
    tile: Some(48.0),
    magnify: Some(true),
    sheen: [0.0; 2],
    rim: [[0.0; 4]; 2],
    lens: false,
    shadow_blur: 10.0,
    shadow_y: 4.0,
};

const fn c8(r: u8, g: u8, b: u8, a: u8) -> Rgba {
    [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, a as f32 / 255.0]
}

/// The menu bar's frosted glass, on everything: light or dark smoked glass, a hairline, a soft
/// shadow; 48 px icons with 9 px padding on a shelf 36 % round. The default theme.
pub const GLASS: Tokens = Tokens {
    tint: [c8(245, 245, 247, 128), c8(28, 28, 30, 102)],
    radius: 0.36,
    pad: 9.0 / 48.0,
    // Cells carry half a gap on each side (6 px): 3 more make 9 px at the ends.
    pad_x: 3.0 / 48.0,
    edge_gap: 8.0,
    outline: 0.12,
    highlight: 1.2,
    shadow: 0.2,
    shadow_blur: 16.0,
    shadow_y: 6.0,
    ..APPLE
};

/// Built-in themes, in the order Settings lists them. Each styles the whole app: the dock, the
/// menu bar, and every menu and panel (`surface`).
pub const BUILTIN: [(&str, Tokens); 11] = [
    ("Glass", GLASS),
    ("Apple", APPLE),
    ("Clear Glass", Tokens { tint: [[1.0, 1.0, 1.0, 0.05], [0.0, 0.0, 0.0, 0.12]], outline: 0.10, highlight: 1.6, shadow: 0.06, tile: None, magnify: None, ..APPLE }),
    // Solid grey: light grey in light mode, near-black in dark.
    ("Graphite", Tokens { tint: [rgba(0xE5E5EA, 0.78), rgba(0x1C1C1E, 0.66)], dot: Some([rgba(0x1C1C1E, 1.0), WHITE]), outline: 0.35, shadow: 0.22, tile: None, magnify: None, ..APPLE }),
    // Black like the notch, solid everywhere.
    ("Black", Tokens { glass: 0.0, tint: [rgba(0x000000, 0.96), rgba(0x000000, 0.96)], dot: Some([WHITE, WHITE]), outline: 0.5, highlight: 0.5, shadow: 0.3, tile: None, magnify: None, ..GLASS }),
    ("Accent", Tokens { accent: true, tile: None, magnify: None, ..GLASS }),
    ("Wallpaper", Tokens { wallpaper: true, tile: None, magnify: None, ..APPLE }),
    ("Minimal", Tokens { shelf: false, indicator_size: 3.0, icon_shadow: 0.28, pad: 0.12, tile: None, magnify: None, ..APPLE }),
    ("Pill", Tokens { radius: 0.5, pad: 0.08, pad_x: 0.22, tile: Some(40.0), magnify: Some(false), ..APPLE }),
    ("Taskbar", Tokens { full_width: true, edge_gap: 0.0, radius: 0.0, pad: 0.14, indicator: Indicator::Bar, indicator_size: 3.0, shadow: 0.0, tile: Some(40.0), magnify: Some(false), ..APPLE }),
    ("Mono", Tokens { mono: true, tile: None, magnify: None, ..APPLE }),
];

/// Removed themes and the one that replaces them (Muelle's materials became Glass).
pub fn renamed(name: &str) -> Option<&'static str> {
    ["Muelle", "Muelle Frosted", "Muelle Clear", "Liquid Glass"].iter().any(|o| o.eq_ignore_ascii_case(name)).then_some("Glass")
}

thread_local! {
    /// The last theme `current` resolved (a theme file is read once, not every frame).
    static CURRENT: std::cell::RefCell<Option<(String, Tokens)>> = const { std::cell::RefCell::new(None) };
}

/// `resolve`, remembered: for surfaces that ask every frame (menu bar, menus, panels).
pub fn current(name: &str) -> Tokens {
    CURRENT.with(|c| {
        let mut c = c.borrow_mut();
        match &*c {
            Some((n, t)) if n == name => *t,
            _ => {
                let t = resolve(name);
                *c = Some((name.to_string(), t));
                t
            }
        }
    })
}

/// Read theme files again on the next `current` (after an edit or a new choice).
pub fn forget() {
    CURRENT.with(|c| c.borrow_mut().take());
}

/// The shelf colour of `tk` in light (0) or dark (1): its tint, or the wallpaper's or Windows'
/// accent colour.
pub fn tint(tk: &Tokens, pair: usize) -> Rgba {
    if tk.wallpaper {
        let c = wallpaper_color().unwrap_or([0.35, 0.35, 0.38]);
        [c[0], c[1], c[2], 0.42]
    } else if tk.accent {
        let [r, g, b] = accent();
        [r * 0.8, g * 0.8, b * 0.8, 0.62]
    } else {
        tk.tint[pair.min(1)]
    }
}

/// A theme on a flat surface: the menu bar, or (`dense`) a menu or panel.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Surface {
    /// How much live frosted glass shows through (0: none).
    pub glass: f32,
    pub fill: Rgba,
    pub ink: [f32; 3],
    /// Barely any fill (Clear Glass, Minimal on the bar): white ink with a shadow under it.
    pub clear: bool,
}

/// Theme `tk` on a surface. `see_through`: glass is allowed (Windows' transparency effects on and
/// Reduce transparency off). Text must read on it, so a thin tint gets the Glass theme's density
/// (menus and panels always; the bar unless the theme is clear).
pub fn surface(tk: &Tokens, dark: bool, see_through: bool, high_contrast: bool, dense: bool) -> Surface {
    if high_contrast {
        return Surface { glass: 0.0, fill: [0.0, 0.0, 0.0, 1.0], ink: [1.0; 3], clear: false };
    }
    let pair = dark as usize;
    let mut t = tint(tk, pair);
    let clear = !dense && (!tk.shelf || t[3] < 0.15);
    if clear {
        let glass = if see_through && tk.shelf { tk.glass } else { 0.0 };
        return Surface { glass, fill: if tk.shelf { t } else { [0.0; 4] }, ink: [1.0; 3], clear: true };
    }
    if !tk.shelf || t[3] < 0.15 {
        t = GLASS.tint[pair];
    }
    let floor = if dense { [0.62, 0.42] } else { [0.5, 0.4] }[pair];
    t[3] = t[3].max(floor);
    let bg = if pair == 0 { [0.85; 3] } else { [0.15; 3] };
    let (glass, fill) = if see_through && tk.glass > 0.0 {
        (tk.glass, t)
    } else {
        let c = over(t, if pair == 0 { [0.93; 3] } else { [0.12; 3] });
        (0.0, [c[0], c[1], c[2], 1.0])
    };
    // Whichever ink reads better: they tie at a luminance of about 0.19.
    let dark_ink = luminance(over(fill, bg)) > 0.19;
    Surface { glass, fill, ink: if dark_ink { [0.07, 0.07, 0.08] } else { [1.0; 3] }, clear: false }
}

/// The app's theme on a surface, as the user set it (Settings ▸ Appearance).
pub fn surface_of(a: &crate::app::App, dense: bool) -> Surface {
    surface(&current(&a.store.dock.theme), a.theme_dark(), a.transparency && !a.store.settings.solid, a.high_contrast, dense)
}

/// The app's theme on menus and panels.
pub fn menu_look(a: &crate::app::App) -> crate::menu::Look {
    let s = surface_of(a, true);
    crate::menu::Look { tint: s.fill, glass: s.glass, ink: s.ink, light: s.ink[0] < 0.5 }
}

/// Every theme name: built-ins, then theme files.
pub fn names() -> Vec<String> {
    let mut v: Vec<String> = BUILTIN.iter().map(|b| b.0.to_string()).collect();
    for n in file_names() {
        if !v.iter().any(|b| b.eq_ignore_ascii_case(&n)) {
            v.push(n);
        }
    }
    v
}

/// The tokens for a theme name (Glass if it's unknown or its file doesn't load).
pub fn resolve(name: &str) -> Tokens {
    if let Some(b) = BUILTIN.iter().find(|b| b.0.eq_ignore_ascii_case(name)) {
        return b.1;
    }
    load_file(name).unwrap_or(GLASS)
}

fn dir() -> Option<std::path::PathBuf> {
    crate::store::data_dir().map(|d| d.join("themes"))
}

fn file_names() -> Vec<String> {
    let Some(rd) = dir().and_then(|d| std::fs::read_dir(d).ok()) else { return Vec::new() };
    let mut v: Vec<String> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("json"))).filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().to_string())).collect();
    v.sort();
    v
}

fn load_file(name: &str) -> Option<Tokens> {
    let path = dir()?.join(format!("{name}.json"));
    if std::fs::metadata(&path).ok()?.len() > 64 * 1024 {
        return None; // a theme is a few hundred bytes
    }
    parse(&std::fs::read_to_string(path).ok()?).ok()
}

// ---------------- theme files ----------------

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HexPair {
    light: String,
    dark: String,
}

/// Every token is optional in a file; missing ones keep the Apple value.
#[derive(Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct FileTokens {
    #[serde(skip_serializing_if = "Option::is_none")]
    shelf: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    glass: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tint: Option<HexPair>,
    #[serde(skip_serializing_if = "Option::is_none")]
    wallpaper: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    accent: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    radius: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pad: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pad_x: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    edge_gap: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    full_width: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    indicator: Option<Indicator>,
    #[serde(skip_serializing_if = "Option::is_none")]
    indicator_size: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dot: Option<HexPair>,
    #[serde(skip_serializing_if = "Option::is_none")]
    outline: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    highlight: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    shadow: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    icon_shadow: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mono: Option<bool>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ThemeFile {
    schema: u32,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    author: Option<String>,
    tokens: FileTokens,
}

/// "#RRGGBB" or "#RRGGBBAA".
fn hex(s: &str) -> Result<Rgba, String> {
    let h = s.strip_prefix('#').ok_or_else(|| format!("colour {s:?} must start with #"))?;
    let v = u32::from_str_radix(h, 16).map_err(|_| format!("colour {s:?} isn't hex"))?;
    match h.len() {
        6 => Ok(rgba(v, 1.0)),
        8 => Ok(rgba(v >> 8, (v & 0xff) as f32 / 255.0)),
        _ => Err(format!("colour {s:?} must be #RRGGBB or #RRGGBBAA")),
    }
}

fn to_hex(c: Rgba) -> String {
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    format!("#{:02X}{:02X}{:02X}{:02X}", b(c[0]), b(c[1]), b(c[2]), b(c[3]))
}

fn pair(p: &HexPair) -> Result<Pair, String> {
    Ok([hex(&p.light)?, hex(&p.dark)?])
}

/// Parse and validate a theme file. Numbers are clamped into ranges that can't break layout.
pub fn parse(text: &str) -> Result<Tokens, String> {
    let f: ThemeFile = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if f.schema != 2 {
        return Err(format!("schema {} isn't supported (2 is)", f.schema));
    }
    let t = f.tokens;
    let mut k = Tokens { tile: None, magnify: None, ..APPLE };
    let c = |v: Option<f32>, lo: f32, hi: f32, d: f32| v.map_or(d, |v| if v.is_finite() { v.clamp(lo, hi) } else { d });
    k.shelf = t.shelf.unwrap_or(k.shelf);
    k.glass = c(t.glass, 0.0, 1.0, k.glass);
    if let Some(p) = &t.tint {
        k.tint = pair(p)?;
    }
    k.wallpaper = t.wallpaper.unwrap_or(k.wallpaper);
    k.accent = t.accent.unwrap_or(k.accent);
    k.radius = c(t.radius, 0.0, 0.5, k.radius);
    k.pad = c(t.pad, 0.04, 0.3, k.pad);
    k.pad_x = c(t.pad_x, 0.04, 0.4, k.pad_x);
    k.edge_gap = c(t.edge_gap, 0.0, 24.0, k.edge_gap);
    k.full_width = t.full_width.unwrap_or(k.full_width);
    k.indicator = t.indicator.unwrap_or(k.indicator);
    k.indicator_size = c(t.indicator_size, 2.0, 8.0, k.indicator_size);
    k.outline = c(t.outline, 0.0, 1.0, k.outline);
    k.highlight = c(t.highlight, 0.0, 2.5, k.highlight);
    k.shadow = c(t.shadow, 0.0, 0.5, k.shadow);
    k.icon_shadow = c(t.icon_shadow, 0.0, 0.5, k.icon_shadow);
    k.mono = t.mono.unwrap_or(k.mono);
    if let Some(p) = &t.dot {
        let d = pair(p)?;
        // Contrast: a dot that doesn't stand out from the shelf falls back to the automatic colour.
        let ok = (0..2).all(|i| contrast(d[i], over(k.tint[i], if i == 0 { [0.85; 3] } else { [0.15; 3] })) >= 3.0);
        k.dot = ok.then_some(d);
    }
    Ok(k)
}

/// A theme as a file (Settings ▸ Save a copy).
pub fn to_file(name: &str, k: &Tokens) -> String {
    let hp = |p: Pair| HexPair { light: to_hex(p[0]), dark: to_hex(p[1]) };
    let f = ThemeFile {
        schema: 2,
        name: name.to_string(),
        author: None,
        tokens: FileTokens {
            shelf: Some(k.shelf),
            glass: Some(k.glass),
            tint: Some(hp(k.tint)),
            wallpaper: Some(k.wallpaper),
            accent: Some(k.accent),
            radius: Some(k.radius),
            pad: Some(k.pad),
            pad_x: Some(k.pad_x),
            edge_gap: Some(k.edge_gap),
            full_width: Some(k.full_width),
            indicator: Some(k.indicator),
            indicator_size: Some(k.indicator_size),
            dot: k.dot.map(hp),
            outline: Some(k.outline),
            highlight: Some(k.highlight),
            shadow: Some(k.shadow),
            icon_shadow: Some(k.icon_shadow),
            mono: Some(k.mono),
        },
    };
    serde_json::to_string_pretty(&f).unwrap_or_default()
}

/// Save the tokens of `theme` as a new, editable theme file; returns its name.
pub fn save_copy(theme: &str) -> Option<String> {
    let d = dir()?;
    std::fs::create_dir_all(&d).ok()?;
    let base = format!("{theme} copy");
    let name = (1..100).map(|n| if n == 1 { base.clone() } else { format!("{base} {n}") }).find(|n| !d.join(format!("{n}.json")).exists())?;
    std::fs::write(d.join(format!("{name}.json")), to_file(&name, &resolve(theme))).ok()?;
    Some(name)
}

/// Open the themes folder in Explorer (creating it).
pub fn open_folder() {
    if let Some(d) = dir() {
        let _ = std::fs::create_dir_all(&d);
        crate::dock::apps::launch(&d.to_string_lossy());
    }
}

// ---------------- colour maths ----------------

fn lin(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

pub fn luminance(c: [f32; 3]) -> f32 {
    0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2])
}

/// WCAG contrast ratio of two colours (alpha ignored).
pub fn contrast(a: Rgba, b: [f32; 3]) -> f32 {
    let (x, y) = (luminance([a[0], a[1], a[2]]), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// `c` composited over an opaque `bg`.
pub fn over(c: Rgba, bg: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|i| c[i] * c[3] + bg[i] * (1.0 - c[3]))
}

// ---------------- wallpaper and accent ----------------

/// Average wallpaper colour, packed 0x01RRGGBB (0 = not known yet).
static WALL: AtomicU32 = AtomicU32::new(0);

pub fn wallpaper_color() -> Option<[f32; 3]> {
    let v = WALL.load(Ordering::Relaxed);
    (v != 0).then(|| [((v >> 16) & 0xff) as f32 / 255.0, ((v >> 8) & 0xff) as f32 / 255.0, (v & 0xff) as f32 / 255.0])
}

/// Work out the wallpaper's average colour on a worker thread; the dock redraws when it lands.
pub fn refresh_wallpaper() {
    std::thread::spawn(|| {
        crate::sys::com_mta();
        let c = wallpaper_average().unwrap_or([0.35, 0.35, 0.38]);
        let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0) as u32;
        let packed = 0x0100_0000 | (b(c[0]) << 16) | (b(c[1]) << 8) | b(c[2]);
        if WALL.swap(packed, Ordering::Relaxed) != packed {
            crate::sys::post_raw(super::WM_DOCK_REFRESH, 0, 0);
        }
    });
}

fn wallpaper_average() -> Option<[f32; 3]> {
    use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};
    let mut buf = [0u16; 520];
    unsafe {
        SystemParametersInfoW(SPI_GETDESKWALLPAPER, buf.len() as u32, Some(buf.as_mut_ptr() as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).ok()?;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let path = String::from_utf16_lossy(&buf[..n]);
    if path.is_empty() {
        // A solid-colour desktop.
        let c = unsafe { windows::Win32::Graphics::Gdi::GetSysColor(windows::Win32::Graphics::Gdi::COLOR_DESKTOP) };
        return Some([(c & 0xff) as f32 / 255.0, ((c >> 8) & 0xff) as f32 / 255.0, ((c >> 16) & 0xff) as f32 / 255.0]);
    }
    let (_, _, px) = crate::sys::image_pixels(&path, 32)?;
    Some(average(&px))
}

/// Mean colour of BGRA pixels.
pub fn average(px: &[u8]) -> [f32; 3] {
    let n = (px.len() / 4).max(1) as f32;
    let mut s = [0f32; 3];
    for p in px.as_chunks::<4>().0 {
        s[0] += p[2] as f32;
        s[1] += p[1] as f32;
        s[2] += p[0] as f32;
    }
    s.map(|v| v / n / 255.0)
}

/// Windows' accent colour (for Mono).
pub fn accent() -> [f32; 3] {
    let (mut c, mut opaque) = (0u32, windows::core::BOOL(0));
    unsafe {
        if windows::Win32::Graphics::Dwm::DwmGetColorizationColor(&mut c, &mut opaque).is_err() {
            return [0.0, 0.47, 0.84];
        }
    }
    [((c >> 16) & 0xff) as f32 / 255.0, ((c >> 8) & 0xff) as f32 / 255.0, (c & 0xff) as f32 / 255.0]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_builtin_resolves_and_glass_is_the_fallback() {
        for (n, t) in BUILTIN {
            assert_eq!(resolve(n), t);
            assert_eq!(resolve(&n.to_uppercase()), t, "names are case-insensitive");
        }
        assert_eq!(resolve("no such theme"), GLASS);
        assert_eq!(renamed("muelle frosted"), Some("Glass"));
        assert_eq!(renamed("Muelle copy"), None, "a theme file keeps its name");
    }

    #[test]
    fn files_are_validated_clamped_and_round_trip() {
        let ok = r##"{"schema": 2, "name": "Neon", "tokens": {"radius": 9, "pad": 0.1, "indicator": "bar", "tint": {"light": "#FFFFFF33", "dark": "#101012"}}}"##;
        let t = parse(ok).expect("valid theme");
        assert_eq!(t.radius, 0.5, "clamped");
        assert_eq!(t.pad, 0.1);
        assert_eq!(t.indicator, Indicator::Bar);
        assert!((t.tint[0][3] - 0.2).abs() < 0.01 && t.tint[1][3] == 1.0);
        assert_eq!(t.tile, None, "files never change the icon size");
        assert!(parse(r#"{"schema": 2, "name": "x", "tokens": {"script": "rm -rf"}}"#).is_err(), "unknown keys are rejected");
        assert!(parse(r##"{"schema": 2, "name": "x", "tokens": {"tint": "#FFFFFF"}}"##).is_err(), "single colours are rejected: light/dark pairs only");
        assert!(parse(r#"{"schema": 1, "name": "x", "tokens": {}}"#).is_err());
        assert!(parse(r##"{"schema": 2, "name": "x", "tokens": {"tint": {"light": "red", "dark": "#000"}}}"##).is_err());
        let back = parse(&to_file("Copy", &t)).expect("exported file loads");
        assert_eq!(back.indicator, t.indicator);
        assert!((back.tint[0][3] - t.tint[0][3]).abs() < 0.01);
    }

    #[test]
    fn light_mode_lightens_every_theme_but_black() {
        for (name, tk) in BUILTIN.iter().filter(|(n, _)| !matches!(*n, "Black" | "Accent" | "Wallpaper")) {
            let (light, dark) = (surface(tk, false, false, false, true), surface(tk, true, false, false, true));
            assert!(light.ink[0] < 0.5 && dark.ink[0] > 0.5, "{name}: dark ink on light, light ink on dark");
        }
    }

    #[test]
    fn every_theme_reads_on_the_bar_and_in_menus() {
        for (n, t) in BUILTIN.iter().filter(|b| !b.1.accent && !b.1.wallpaper) {
            for (dark, see) in [(false, false), (false, true), (true, false), (true, true)] {
                let bg = if dark { [0.15; 3] } else { [0.85; 3] };
                for dense in [false, true] {
                    let s = surface(t, dark, see, false, dense);
                    if s.clear {
                        assert!(!dense, "{n}: menus always have a body");
                        continue;
                    }
                    let c = contrast([s.ink[0], s.ink[1], s.ink[2], 1.0], over(s.fill, bg));
                    assert!(c >= 4.5, "{n} dark={dark} glass={see} menu={dense}: {c:.1}:1");
                    assert_eq!(s.glass > 0.0, see && t.glass > 0.0, "{n}: glass only when allowed");
                }
            }
        }
        assert_eq!(surface(&GLASS, true, true, true, true).fill, [0.0, 0.0, 0.0, 1.0], "high contrast is solid black");
    }

    #[test]
    fn low_contrast_dots_fall_back() {
        let grey = r##"{"schema": 2, "name": "x", "tokens": {"dot": {"light": "#DADADA", "dark": "#2A2A2A"}}}"##;
        assert_eq!(parse(grey).unwrap().dot, None, "grey on grey is unreadable");
        let good = r##"{"schema": 2, "name": "x", "tokens": {"dot": {"light": "#000000", "dark": "#FFFFFF"}}}"##;
        assert!(parse(good).unwrap().dot.is_some());
    }

    #[test]
    fn colour_maths() {
        assert!((contrast([0.0, 0.0, 0.0, 1.0], [1.0; 3]) - 21.0).abs() < 0.01);
        assert_eq!(average(&[0, 0, 255, 255, 255, 0, 0, 255]), [0.5, 0.0, 0.5]);
        assert_eq!(over([1.0, 1.0, 1.0, 0.5], [0.0; 3]), [0.5; 3]);
    }
}
