//! Icon packs and custom icons, for the dock only (Windows' own icons are never changed).
//!
//! A pack is a folder in `%APPDATA%\Perch\icons\`: image files named after the app they replace,
//! plus an optional `manifest.json`:
//! `{"name": "Neon", "author": "…", "aliases": {"jetbrains*": "jetbrains.png"}, "unmatched": "keep"}`.
//! An app is matched by, in order: its full id (AUMID), its package name (the AUMID before `_`),
//! its program name (`msedge`), its display name (`Microsoft Edge`), then the wildcard aliases.
//! `unmatched: "conform"` draws apps the pack doesn't cover in one tint, so mixed docks match.
//!
//! Every custom or pack icon is normalised when drawn (`norm`): trimmed to its visible pixels and
//! sized like a system icon; square full-bleed art gets rounded corners.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const EXTS: [&str; 5] = ["png", "ico", "jpg", "jpeg", "bmp"];
/// Bigger files aren't icons (and aren't decoded).
const MAX_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Serialize, Deserialize, Default, Debug)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub aliases: HashMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unmatched: Option<String>,
    /// Imported packs: what it was made from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Imported packs: the guesses to check and the art that matched nothing (Settings ▸ Review).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub review: Vec<Review>,
}

/// One imported image the user may want to look at: a "Check" guess, or unmatched art.
#[derive(Serialize, Deserialize, Default, Debug, Clone, PartialEq)]
pub struct Review {
    /// Where it is now, inside the pack (`msedge.png`, `unmatched\foo.png`).
    pub file: String,
    /// Its path in what was imported.
    pub from: String,
    /// Its cleaned name (what it was matched by).
    pub label: String,
    /// The app it's used for ("" = none) and that app's name.
    pub app: String,
    pub app_name: String,
    /// Match score (0 = unmatched; 100 = picked by the user).
    pub score: u8,
    #[serde(default)]
    pub dark: bool,
}

/// A pack's manifest (default if missing or unreadable).
pub fn manifest(dir: &Path) -> Manifest {
    std::fs::read_to_string(dir.join("manifest.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn root_dir() -> Option<PathBuf> {
    root()
}

#[derive(Debug, Default)]
pub struct Pack {
    /// Lower-case file stem → file.
    files: HashMap<String, PathBuf>,
    /// Lower-case pattern (`*` at either end) → file.
    aliases: Vec<(String, PathBuf)>,
    /// Apps the pack doesn't cover are drawn in one tint.
    pub conform: bool,
}

fn root() -> Option<PathBuf> {
    crate::store::data_dir().map(|d| d.join("icons"))
}

/// Installed packs (folder names).
pub fn names() -> Vec<String> {
    let Some(rd) = root().and_then(|d| std::fs::read_dir(d).ok()) else { return Vec::new() };
    let mut v: Vec<String> = rd.flatten().filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().to_string()).collect();
    v.sort_by_key(|n| n.to_lowercase());
    v
}

/// Open the packs folder (or one pack's, `pack` non-empty) in Explorer, creating it.
pub fn open_folder(pack: &str) {
    if pack.contains(['\\', '/']) || pack.contains("..") {
        return;
    }
    if let Some(d) = root().map(|r| if pack.is_empty() { r } else { r.join(pack) }) {
        let _ = std::fs::create_dir_all(&d);
        super::apps::launch(&d.to_string_lossy());
    }
}

pub fn load(name: &str) -> Option<Pack> {
    if name.is_empty() || name.contains(['\\', '/']) || name.contains("..") {
        return None;
    }
    load_dir(&root()?.join(name))
}

pub(super) fn load_dir(dir: &Path) -> Option<Pack> {
    let man = manifest(dir);
    // Icons sit in `icons\` or directly in the pack folder.
    let icons = if dir.join("icons").is_dir() { dir.join("icons") } else { dir.to_path_buf() };
    let mut files = HashMap::new();
    for e in std::fs::read_dir(&icons).ok()?.flatten() {
        let p = e.path();
        let ok_ext = p.extension().is_some_and(|x| EXTS.iter().any(|e| x.eq_ignore_ascii_case(e)));
        if ok_ext && e.metadata().is_ok_and(|m| m.is_file() && m.len() <= MAX_BYTES) {
            if let Some(stem) = p.file_stem() {
                files.insert(stem.to_string_lossy().to_lowercase(), p);
            }
        }
    }
    let aliases = man
        .aliases
        .iter()
        .filter_map(|(pat, f)| {
            // Alias targets stay inside the pack.
            let p = icons.join(f);
            (!f.contains("..") && p.is_file()).then(|| (pat.to_lowercase(), p))
        })
        .collect();
    Some(Pack { files, aliases, conform: man.unmatched.as_deref() == Some("conform") })
}

/// Names an app can be matched by, most specific first.
pub fn candidates(id: &str, name: &str) -> Vec<String> {
    let id = id.to_lowercase();
    let mut v = Vec::new();
    if id.contains('!') {
        v.push(id.replace('!', "_")); // file names can't hold every AUMID character
        v.push(id.clone());
        if let Some(pkg) = id.split(['_', '!']).next() {
            v.push(pkg.to_string());
        }
    } else if id.contains(['\\', '/']) || id.ends_with(".exe") {
        if let Some(stem) = Path::new(&id).file_stem() {
            v.push(stem.to_string_lossy().to_string());
        }
    } else {
        v.push(id.clone()); // an AUMID without a package ("MSEdge", "Microsoft.VisualStudioCode")
    }
    if !name.is_empty() {
        v.push(name.to_lowercase());
    }
    v
}

fn wild(pat: &str, s: &str) -> bool {
    match (pat.strip_prefix('*'), pat.strip_suffix('*')) {
        (Some(p), _) if p.ends_with('*') => s.contains(&p[..p.len() - 1]),
        (Some(p), _) => s.ends_with(p),
        (_, Some(p)) => s.starts_with(p),
        _ => s == pat,
    }
}

impl Pack {
    /// The pack's icon for an app (`id`: AUMID or program path; `name`: what the dock shows).
    /// `dark`: Windows is in dark mode, so `<name>.dark.png` wins over `<name>.png` (and is still
    /// used in light mode when it's the only art).
    pub fn find(&self, id: &str, name: &str, dark: bool) -> Option<&Path> {
        let c = candidates(id, name);
        let has = |k: &str| self.files.contains_key(k) || self.files.contains_key(&format!("{k}.dark"));
        // A file named for the app, else the file an alias points at (and its dark twin).
        let key = c.iter().find(|k| has(k)).cloned().or_else(|| {
            let f = &c.iter().find_map(|k| self.aliases.iter().find(|(p, _)| wild(p, k)))?.1;
            Some(f.file_stem()?.to_string_lossy().to_lowercase().trim_end_matches(".dark").to_string())
        })?;
        let (l, d) = (self.files.get(&key), self.files.get(&format!("{key}.dark")));
        if dark { d.or(l) } else { l.or(d) }.map(|p| p.as_path())
    }
}

/// Style packs: a look drawn over whichever icon answered (custom, pack art or the system's), so
/// they cover every app with nothing to download. Index = `DockCfg::icon_style`.
pub const STYLES: [&str; 5] = ["Original", "Clear", "Mono", "Graphite", "Pastel"];
pub const STYLE_CLEAR: u8 = 1;
pub const STYLE_MONO: u8 = 2;

/// Restyle a premultiplied BGRA icon `w` pixels wide. Done once per icon and cached by the
/// caller, so it costs nothing per frame.
/// - Clear: frosted, colourless glass with a bright rim along the icon's own outline.
/// - Mono: brightness mapped onto a ramp of `accent`.
/// - Graphite: 80 % desaturated, 25 % darker.
/// - Pastel: 35 % less saturated, lifted 30 % toward white.
pub fn style_px(w: usize, px: &[u8], style: u8, accent: [f32; 3]) -> Vec<u8> {
    let mut out = px.to_vec();
    if style == 0 || style as usize >= STYLES.len() || w == 0 {
        return out;
    }
    let h = px.len() / 4 / w;
    let alpha = |x: isize, y: isize| if x < 0 || y < 0 || x >= w as isize || y >= h as isize { 0 } else { px[(y as usize * w + x as usize) * 4 + 3] };
    for (i, p) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let a = p[3] as f32 / 255.0;
        if a <= 0.0 {
            continue;
        }
        // Premultiplied BGRA → straight RGB.
        let c = [p[2] as f32 / 255.0 / a, p[1] as f32 / 255.0 / a, p[0] as f32 / 255.0 / a].map(|v| v.clamp(0.0, 1.0));
        let l = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
        let (rgb, a2) = match style {
            STYLE_CLEAR => {
                let (x, y) = ((i % w) as isize, (i / w) as isize);
                let rim = a > 0.5 && [(-2, 0), (2, 0), (0, -2), (0, 2)].iter().any(|(dx, dy)| alpha(x + dx, y + dy) < 64);
                if rim { ([1.0; 3], a) } else { ([0.72 + 0.28 * l; 3], a * 0.82) }
            }
            STYLE_MONO => ([0, 1, 2].map(|k| accent[k] * (0.35 + 0.65 * l) + (1.0 - accent[k]) * 0.55 * l * l), a),
            3 => (c.map(|v| (l + (v - l) * 0.2) * 0.75), a),
            _ => (c.map(|v| { let s = l + (v - l) * 0.65; s + (1.0 - s) * 0.3 }), a),
        };
        p[3] = (a2 * 255.0).round() as u8;
        for (k, ch) in [2usize, 1, 0].into_iter().enumerate() {
            p[ch] = (rgb[k].clamp(0.0, 1.0) * a2 * 255.0).round() as u8;
        }
    }
    out
}

/// Where the visible pixels of an icon are, and whether it's square full-bleed art.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Norm {
    /// Visible bounds as fractions of the image (x, y, w, h).
    pub bounds: [f32; 4],
    /// Opaque edge to edge: drawn with rounded corners like system icons.
    pub full_bleed: bool,
}

/// Measure premultiplied BGRA pixels.
pub fn norm(w: u32, h: u32, px: &[u8]) -> Norm {
    let (w, h) = (w as usize, h as usize);
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
    for y in 0..h {
        for x in 0..w {
            if px.get((y * w + x) * 4 + 3).is_some_and(|&a| a > 24) {
                x0 = x0.min(x);
                x1 = x1.max(x + 1);
                y0 = y0.min(y);
                y1 = y1.max(y + 1);
            }
        }
    }
    if x1 <= x0 || y1 <= y0 {
        return Norm { bounds: [0.0, 0.0, 1.0, 1.0], full_bleed: false };
    }
    let alpha = |x: usize, y: usize| px.get((y * w + x) * 4 + 3).copied().unwrap_or(0);
    let corners = [(x0, y0), (x1 - 1, y0), (x0, y1 - 1), (x1 - 1, y1 - 1)];
    let full_bleed = corners.iter().all(|&(x, y)| alpha(x, y) > 200) && (x1 - x0) * 10 >= w * 9 && (y1 - y0) * 10 >= h * 9;
    let (fw, fh) = (w as f32, h as f32);
    Norm { bounds: [x0 as f32 / fw, y0 as f32 / fh, (x1 - x0) as f32 / fw, (y1 - y0) as f32 / fh], full_bleed }
}

/// Where to draw an image so its visible part fills `body` × the square `r` (DIPs), centred,
/// keeping its aspect: (x, y, w, h) of the whole image.
pub fn place(n: &Norm, r: [f32; 4], body: f32) -> [f32; 4] {
    let [bx, by, bw, bh] = n.bounds;
    let side = r[2].min(r[3]) * body;
    let k = side / bw.max(bh).max(1e-3); // whole-image size that makes the visible part `side`
    let (cx, cy) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
    [cx - (bx + bw / 2.0) * k, cy - (by + bh / 2.0) * k, k, k]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_match_by_id_package_program_name_and_alias() {
        let dir = std::env::temp_dir().join(format!("perch-pack-{}", std::process::id()));
        let icons = dir.join("icons");
        std::fs::create_dir_all(&icons).unwrap();
        for f in ["msedge.png", "microsoft.windowscalculator.png", "notepad++.png", "jetbrains.png", "huge.txt"] {
            std::fs::write(icons.join(f), b"x").unwrap();
        }
        std::fs::write(dir.join("manifest.json"), r#"{"name": "T", "aliases": {"jetbrains*": "jetbrains.png", "evil": "../../x.png"}, "unmatched": "conform"}"#).unwrap();
        let p = load_dir(&dir).unwrap();
        assert!(p.conform);
        let f = |id: &str, name: &str| p.find(id, name, false).and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string());
        assert_eq!(f(r"C:\Program Files\Edge\msedge.exe", "Microsoft Edge").as_deref(), Some("msedge.png"));
        assert_eq!(f("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App", "Calculator").as_deref(), Some("microsoft.windowscalculator.png"));
        assert_eq!(f(r"C:\x\other.exe", "Notepad++").as_deref(), Some("notepad++.png"), "by display name");
        assert_eq!(f(r"C:\JB\jetbrains-idea64.exe", "IDEA").as_deref(), Some("jetbrains.png"), "by alias");
        assert_eq!(f(r"C:\x\nothing.exe", "Nothing"), None);
        assert_eq!(p.aliases.len(), 1, "aliases can't point outside the pack");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(load("..\\..\\Windows").is_none());
    }

    #[test]
    fn dark_art_wins_in_dark_mode_and_fills_in_for_light() {
        let mut p = Pack::default();
        p.files.insert("msedge".into(), "light.png".into());
        p.files.insert("msedge.dark".into(), "dark.png".into());
        p.files.insert("code.dark".into(), "code-dark.png".into());
        let f = |id: &str, dark| p.find(id, "", dark).map(|p| p.to_string_lossy().to_string());
        assert_eq!(f(r"C:\x\msedge.exe", false).as_deref(), Some("light.png"));
        assert_eq!(f(r"C:\x\msedge.exe", true).as_deref(), Some("dark.png"));
        assert_eq!(f(r"C:\x\code.exe", false).as_deref(), Some("code-dark.png"), "only dark art: used in light mode too");
    }

    fn px(c: [u8; 4]) -> Vec<u8> {
        // One straight-colour RGBA pixel → premultiplied BGRA.
        let a = c[3] as f32 / 255.0;
        vec![(c[2] as f32 * a) as u8, (c[1] as f32 * a) as u8, (c[0] as f32 * a) as u8, c[3]]
    }

    fn rgb(p: &[u8]) -> [f32; 3] {
        let a = p[3] as f32 / 255.0;
        [p[2] as f32 / 255.0 / a, p[1] as f32 / 255.0 / a, p[0] as f32 / 255.0 / a]
    }

    fn sat(c: [f32; 3]) -> f32 {
        c.iter().cloned().fold(0.0, f32::max) - c.iter().cloned().fold(1.0, f32::min)
    }

    fn lum(c: [f32; 3]) -> f32 {
        0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
    }

    #[test]
    fn style_packs_restyle_without_touching_shape() {
        let accent = [0.0, 0.47, 0.84];
        let red = px([220, 40, 40, 255]);
        let orig = rgb(&red);
        // Original: untouched.
        assert_eq!(style_px(1, &red, 0, accent), red);
        // Graphite: darker and much less saturated; alpha unchanged.
        let g = style_px(1, &red, 3, accent);
        assert_eq!(g[3], 255);
        assert!(lum(rgb(&g)) < lum(orig) && sat(rgb(&g)) < sat(orig) * 0.3);
        // Pastel: lighter and softer.
        let p = style_px(1, &red, 4, accent);
        assert!(lum(rgb(&p)) > lum(orig) && sat(rgb(&p)) < sat(orig));
        // Mono: two different hues of equal brightness come out the same colour.
        let a = style_px(1, &px([200, 0, 0, 255]), STYLE_MONO, accent);
        let g_eq: f32 = 0.2126 * 200.0 / 0.7152; // green as bright as that red
        let b = style_px(1, &px([0, g_eq.round() as u8, 0, 255]), STYLE_MONO, accent);
        assert!(a.iter().zip(&b).all(|(x, y)| x.abs_diff(*y) <= 2), "{a:?} vs {b:?}");
        // Transparent pixels stay transparent.
        assert_eq!(style_px(1, &[0, 0, 0, 0], 3, accent), vec![0, 0, 0, 0]);
        // Clear: grey glass inside, a bright rim at the outline.
        let mut icon = Vec::new();
        for _ in 0..(8 * 8) {
            icon.extend(px([30, 120, 220, 255]));
        }
        let c = style_px(8, &icon, STYLE_CLEAR, accent);
        let inner = rgb(&c[(4 * 8 + 4) * 4..][..4]);
        let edge = rgb(&c[..4]);
        assert!((inner[0] - inner[1]).abs() < 0.02 && (inner[1] - inner[2]).abs() < 0.02, "colourless: {inner:?}");
        assert!(edge[0] > inner[0] && c[3] == 255 && c[(4 * 8 + 4) * 4 + 3] < 255, "rim brighter and solid, glass see-through");
    }

    #[test]
    fn normaliser_trims_and_centres() {
        // 10×10, visible 4×2 block at (2, 4).
        let mut px = vec![0u8; 400];
        for y in 4..6 {
            for x in 2..6 {
                px[(y * 10 + x) * 4 + 3] = 255;
            }
        }
        let n = norm(10, 10, &px);
        assert_eq!(n.bounds, [0.2, 0.4, 0.4, 0.2]);
        assert!(!n.full_bleed);
        let r = place(&n, [0.0, 0.0, 100.0, 100.0], 0.9);
        // The visible part is 90 DIPs wide and centred at 50.
        assert!((r[2] * 0.4 - 90.0).abs() < 1e-3);
        assert!((r[0] + (0.2 + 0.2) * r[2] - 50.0).abs() < 1e-3 && (r[1] + 0.5 * r[3] - 50.0).abs() < 1e-3);
        let full = norm(2, 2, &[255; 16]);
        assert!(full.full_bleed && full.bounds == [0.0, 0.0, 1.0, 1.0]);
    }
}
