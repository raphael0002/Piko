//! Icon pack import: any zip, folder or loose images become a pack in `icons\<name>\`, matched to
//! the user's apps automatically, so nobody unzips, renames or converts anything.
//!
//! Pipeline: unpack safely (the zip's directory is checked before anything is written) → find the
//! images (skipping `__MACOSX`, hidden files, previews and banners) → read light / dark variants
//! from folder and file names → match names to apps (program id 100, display name 90, alias
//! table 85, fuzzy 70–84; ≥ 85 applies, 70–84 applies and is listed under "Check", below goes to
//! `unmatched\`) → normalise to a 256 px PNG → save with a manifest. Runs on a worker thread.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use super::icons::{candidates, manifest, Manifest, Review};

const MAX_ENTRIES: usize = 5000;
const MAX_UNPACKED: u64 = 500 * 1024 * 1024;
/// One image bigger than this isn't an icon.
const MAX_FILE: u64 = 20 * 1024 * 1024;
const MIN_PX: u32 = 128;
const OUT_PX: u32 = 256;
/// Matches at or above this are applied without asking.
pub const AUTO: u8 = 85;
const FUZZY: u8 = 70;
const EXTS: [&str; 12] = ["png", "ico", "jpg", "jpeg", "bmp", "gif", "tif", "tiff", "heic", "heif", "webp", "icns"];
/// Names that mark a picture of the pack rather than an icon.
const JUNK: [&str; 13] = ["preview", "cover", "banner", "screenshot", "readme", "license", "licence", "thumbnail", "promo", "header", "mockup", "showcase", "example"];
/// Words that say which appearance a file is for (dropped from its name).
const VARIANT_WORDS: [&str; 7] = ["dark", "light", "clear", "glass", "liquid", "tinted", "mono"];
/// Words that never help find the app.
const NOISE: [&str; 7] = ["icon", "icons", "copy", "logo", "macos", "final", "new"];
/// Folder names that hold icons but don't name one.
const GENERIC: [&str; 7] = ["resources", "contents", "assets", "images", "png", "icns", "appicon"];

/// An app the importer can match: AUMID or program path, and its display name.
#[derive(Clone, Debug)]
pub struct AppRef {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Default)]
pub struct Report {
    /// The new pack's folder name.
    pub pack: String,
    pub auto: usize,
    pub check: usize,
    pub unmatched: usize,
}

/// Short names, Mac apps and Linux icon names → the Windows app they stand for (cleaned names or
/// program ids). Keys are in `clean` form.
const ALIASES: &[(&str, &[&str])] = &[
    ("vs code", &["code", "visual studio code", "visualstudiocode"]),
    ("vscode", &["code", "visual studio code", "visualstudiocode"]),
    ("code", &["code", "visual studio code", "visualstudiocode"]),
    ("chrome", &["chrome", "google chrome"]),
    ("google chrome", &["chrome", "google chrome"]),
    ("edge", &["msedge", "microsoft edge"]),
    ("microsoft edge", &["msedge", "microsoft edge"]),
    ("firefox", &["firefox", "mozilla firefox"]),
    ("mozilla firefox", &["firefox", "mozilla firefox"]),
    ("brave", &["brave", "brave browser"]),
    ("brave browser", &["brave", "brave browser"]),
    ("word", &["winword", "word"]),
    ("microsoft word", &["winword", "word"]),
    ("excel", &["excel"]),
    ("microsoft excel", &["excel"]),
    ("powerpoint", &["powerpnt", "powerpoint"]),
    ("microsoft powerpoint", &["powerpnt", "powerpoint"]),
    ("outlook", &["outlook", "olk"]),
    ("microsoft outlook", &["outlook", "olk"]),
    ("onenote", &["onenote"]),
    ("teams", &["ms teams", "msteams", "microsoft teams"]),
    ("microsoft teams", &["ms teams", "msteams", "microsoft teams"]),
    ("finder", &["explorer", "file explorer"]),
    ("files", &["explorer", "file explorer"]),
    ("nautilus", &["explorer", "file explorer"]),
    ("system file manager", &["explorer", "file explorer"]),
    ("system preferences", &["settings", "systemsettings"]),
    ("system settings", &["settings", "systemsettings"]),
    ("preferences system", &["settings", "systemsettings"]),
    ("gnome control center", &["settings", "systemsettings"]),
    ("terminal", &["terminal", "windows terminal", "wt"]),
    ("iterm", &["terminal", "windows terminal", "wt"]),
    ("iterm2", &["terminal", "windows terminal", "wt"]),
    ("utilities terminal", &["terminal", "windows terminal", "wt"]),
    ("gnome terminal", &["terminal", "windows terminal", "wt"]),
    ("konsole", &["terminal", "windows terminal", "wt"]),
    ("app store", &["microsoft store", "store"]),
    ("activity monitor", &["task manager", "taskmgr"]),
    ("textedit", &["notepad"]),
    ("gedit", &["notepad"]),
    ("accessories text editor", &["notepad"]),
    ("accessories calculator", &["calculator"]),
    ("gnome calculator", &["calculator"]),
    ("preview", &["photos"]),
    ("spotify client", &["spotify"]),
    ("obs", &["obs studio", "obs64"]),
    ("obs studio", &["obs studio", "obs64"]),
    ("obsproject studio", &["obs studio", "obs64"]),
    ("telegram desktop", &["telegram", "telegram desktop"]),
    ("telegramdesktop", &["telegram", "telegram desktop"]),
    ("whatsapp", &["whatsapp"]),
    ("zoom", &["zoom", "zoom workplace"]),
    ("photoshop", &["photoshop", "adobe photoshop"]),
    ("illustrator", &["illustrator", "adobe illustrator"]),
    ("lightroom", &["lightroom", "adobe lightroom"]),
    ("premiere pro", &["adobe premiere pro"]),
    ("after effects", &["afterfx", "adobe after effects"]),
];

// ---------------- names ----------------

fn is_version(t: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    (t.len() > 1 && t.starts_with('v') && digits(&t[1..])) || (t.len() > 1 && t.ends_with('x') && digits(&t[..t.len() - 1])) || (t.contains('x') && t.split('x').all(digits))
}

/// A file or app name reduced to the words that identify it: lower case, no extension-like
/// punctuation, no variant words, numbers ("2", sizes, years), versions, "copy" or "icon".
pub fn clean(s: &str) -> String {
    let s = s.to_lowercase();
    let words: Vec<&str> = s.split(|c: char| !(c.is_alphanumeric() || c == '+')).filter(|t| !t.is_empty() && !VARIANT_WORDS.contains(t) && !NOISE.contains(t) && !t.chars().all(|c| c.is_ascii_digit()) && !is_version(t)).collect();
    words.join(" ")
}

fn nospace(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric() || *c == '+').collect::<String>().to_lowercase()
}

/// 0 plain, 1 light, 2 clear / glass, 3 tinted, 4 mono, 9 dark (lower is the better default).
fn variant(rel: &Path) -> u8 {
    let s = rel.to_string_lossy().to_lowercase();
    let t: Vec<&str> = s.split(|c: char| !c.is_alphanumeric()).collect();
    let has = |w: &[&str]| t.iter().any(|x| w.contains(x));
    if has(&["dark"]) {
        9
    } else if has(&["light"]) {
        1
    } else if has(&["clear", "glass", "liquid"]) {
        2
    } else if has(&["tinted"]) {
        3
    } else if has(&["mono"]) {
        4
    } else {
        0
    }
}

/// What an image is called: its file name, or (for `Safari/icon.png`, `Safari.app/…/AppIcon.icns`)
/// the nearest folder that names something.
fn name_of(rel: &Path) -> String {
    let stem = rel.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let n = clean(&stem);
    if !n.is_empty() && !GENERIC.contains(&n.as_str()) {
        return n;
    }
    for c in rel.parent().into_iter().flat_map(|p| p.components().rev()) {
        let c = c.as_os_str().to_string_lossy();
        let n = clean(c.trim_end_matches(".app"));
        if !n.is_empty() && !GENERIC.contains(&n.as_str()) {
            return n;
        }
    }
    String::new()
}

fn junk(rel: &Path) -> bool {
    let stem = rel.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    JUNK.iter().any(|j| stem.contains(j))
}

// ---------------- matching ----------------

struct Idx {
    app: AppRef,
    /// Program / package ids, without spaces.
    keys: Vec<String>,
    /// Display name, cleaned.
    name: String,
}

fn index(apps: &[AppRef]) -> Vec<Idx> {
    let mut seen = std::collections::HashSet::new();
    apps.iter()
        .filter(|a| !a.id.is_empty() && seen.insert(a.id.to_lowercase()))
        .map(|a| {
            let id = a.id.to_lowercase();
            let mut keys = Vec::new();
            if id.contains(['\\', '/']) || id.ends_with(".exe") {
                if let Some(s) = Path::new(&id).file_stem() {
                    keys.push(nospace(&s.to_string_lossy()));
                }
            } else {
                let pkg = id.split(['_', '!']).next().unwrap_or(&id);
                keys.push(nospace(pkg));
                // Dotted ids: each meaningful part (`Microsoft.Office.WINWORD.EXE.15` → winword).
                for part in pkg.split('.').filter(|p| p.len() >= 3 && !["microsoft", "exe", "com", "org", "app", "windows"].contains(p)) {
                    keys.push(nospace(part));
                }
            }
            keys.retain(|k| !k.is_empty());
            Idx { app: a.clone(), keys, name: clean(&a.name) }
        })
        .collect()
}

fn alias_targets(n: &str) -> Vec<&'static str> {
    // Reverse-DNS names (`org.gnome.Nautilus`, `com.spotify.Client`): also try what follows.
    let toks: Vec<&str> = n.split(' ').collect();
    let tail = if toks.len() >= 2 && ["org", "com", "io", "net", "us", "dev", "app"].contains(&toks[0]) { toks[2.min(toks.len() - 1)..].join(" ") } else { String::new() };
    ALIASES.iter().filter(|(k, _)| *k == n || (!tail.is_empty() && *k == tail)).flat_map(|(_, t)| t.iter().copied()).collect()
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for j in 0..b.len() {
            let cur = row[j + 1];
            row[j + 1] = (prev + (ca != b[j]) as usize).min(row[j] + 1).min(cur + 1);
            prev = cur;
        }
    }
    row[b.len()]
}

/// 0..1: every word of one name inside the other, or close spelling.
fn similarity(a: &str, b: &str) -> f32 {
    let (ta, tb): (Vec<&str>, Vec<&str>) = (a.split(' ').collect(), b.split(' ').collect());
    let (short, long) = if ta.len() <= tb.len() { (&ta, &tb) } else { (&tb, &ta) };
    let (na, nb) = (nospace(a), nospace(b));
    let contain = if !short.is_empty() && short.iter().all(|t| long.contains(t)) { 0.75 + 0.2 * na.len().min(nb.len()) as f32 / na.len().max(nb.len()).max(1) as f32 } else { 0.0 };
    let max = na.chars().count().max(nb.chars().count()).max(1);
    contain.max(1.0 - levenshtein(&na, &nb) as f32 / max as f32)
}

fn score(n: &str, app: &Idx) -> u8 {
    let ns = nospace(n);
    if ns.is_empty() {
        return 0;
    }
    if app.keys.contains(&ns) {
        return 100;
    }
    if !app.name.is_empty() && ns == nospace(&app.name) {
        return 90;
    }
    if alias_targets(n).iter().any(|t| app.keys.contains(&nospace(t)) || nospace(t) == nospace(&app.name)) {
        return 85;
    }
    if app.name.is_empty() {
        return 0;
    }
    let s = similarity(n, &app.name);
    if s >= 0.6 { (FUZZY as f32 + (s - 0.6) / 0.4 * 14.0).min(84.0) as u8 } else { 0 }
}

/// The best app for an image name, and its score (0 = none).
fn best(n: &str, idx: &[Idx]) -> (Option<usize>, u8) {
    let mut b = (None, 0);
    for (i, a) in idx.iter().enumerate() {
        let s = score(n, a);
        if s > b.1 {
            b = (Some(i), s);
        }
    }
    if b.1 < FUZZY { (None, b.1) } else { b }
}

/// Apps to offer for an image in the review list, likeliest first.
pub fn suggestions(label: &str, apps: &[AppRef], n: usize) -> Vec<AppRef> {
    let idx = index(apps);
    let mut v: Vec<(u8, usize)> = idx.iter().enumerate().map(|(i, a)| (score(label, a).max((similarity(label, &a.name) * 60.0) as u8), i)).filter(|(s, _)| *s >= 36).collect(); // a likely name (similarity ≥ 0.6), not noise
    v.sort_by_key(|a| std::cmp::Reverse(a.0));
    v.into_iter().take(n).map(|(_, i)| idx[i].app.clone()).collect()
}

/// The file name an app's art is saved under: a name `Pack::find` looks for.
fn file_key(app: &AppRef) -> String {
    candidates(&app.id, &app.name).into_iter().find(|k| !k.is_empty() && !k.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*']) && !k.ends_with(['.', ' '])).unwrap_or_else(|| nospace(&app.name))
}

// ---------------- reading images ----------------

/// The largest PNG inside an `.icns` (modern icns sizes are PNG; old RLE / JPEG 2000 are skipped).
pub fn icns_png(b: &[u8]) -> Option<&[u8]> {
    if b.len() < 8 || &b[..4] != b"icns" {
        return None;
    }
    let (mut i, mut best): (usize, Option<&[u8]>) = (8, None);
    while i + 8 <= b.len() {
        let len = u32::from_be_bytes(b[i + 4..i + 8].try_into().ok()?) as usize;
        if len < 8 || i + len > b.len() {
            break;
        }
        let data = &b[i + 8..i + len];
        if data.starts_with(b"\x89PNG") && best.is_none_or(|x| data.len() > x.len()) {
            best = Some(data);
        }
        i += len;
    }
    best
}

/// An image file's bytes as something WIC decodes (icns → its PNG).
fn read_image(path: &Path) -> Option<Vec<u8>> {
    let b = std::fs::read(path).ok()?;
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("icns")) { icns_png(&b).map(|p| p.to_vec()) } else { Some(b) }
}

/// Decoded, checked (≥ 128 px, roughly square) and scaled to 256 px.
fn load_icon(path: &Path) -> Option<crate::sys::Pixels> {
    let bytes = read_image(path)?;
    let (w, h, px) = crate::sys::decode_largest(&bytes, OUT_PX)?;
    let ok = w.min(h) >= MIN_PX && w.max(h) as f32 / w.min(h).max(1) as f32 <= 1.25;
    ok.then_some(px)
}

// ---------------- zips ----------------

fn rd16(b: &[u8], i: usize) -> usize {
    b.get(i..i + 2).map_or(0, |s| u16::from_le_bytes([s[0], s[1]]) as usize)
}

fn rd32(b: &[u8], i: usize) -> u64 {
    b.get(i..i + 4).map_or(0, |s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as u64)
}

/// Check a zip's central directory: entry count, unpacked size, no absolute or `..` paths, no links.
pub fn check_central(cd: &[u8], entries: usize) -> Result<(), String> {
    if entries > MAX_ENTRIES {
        return Err(format!("It has more than {MAX_ENTRIES} files."));
    }
    let (mut i, mut total) = (0usize, 0u64);
    for _ in 0..entries {
        if i + 46 > cd.len() || rd32(cd, i) != 0x0201_4b50 {
            return Err("The zip file is damaged.".into());
        }
        let host = cd[i + 5];
        let size = rd32(cd, i + 24);
        let (nl, xl, cl) = (rd16(cd, i + 28), rd16(cd, i + 30), rd16(cd, i + 32));
        let attr = rd32(cd, i + 38);
        let name = String::from_utf8_lossy(cd.get(i + 46..i + 46 + nl).ok_or("The zip file is damaged.")?).replace('\\', "/");
        total += size;
        if size == 0xFFFF_FFFF || total > MAX_UNPACKED {
            return Err("It unpacks to more than 500 MB.".into());
        }
        if name.starts_with('/') || name.contains(':') || name.split('/').any(|c| c == "..") {
            return Err("It contains unsafe file paths.".into());
        }
        if host == 3 && (attr >> 16) & 0o170000 == 0o120000 {
            return Err("It contains links.".into());
        }
        i += 46 + nl + xl + cl;
    }
    Ok(())
}

pub fn check_zip(path: &Path) -> Result<(), String> {
    let bad = |_| "Couldn't read the zip file.".to_string();
    let mut f = std::fs::File::open(path).map_err(bad)?;
    let len = f.metadata().map_err(bad)?.len();
    let tail = len.min(65_557);
    f.seek(SeekFrom::Start(len - tail)).map_err(bad)?;
    let mut buf = vec![0u8; tail as usize];
    f.read_exact(&mut buf).map_err(bad)?;
    let e = buf.windows(4).rposition(|w| w == [0x50, 0x4b, 0x05, 0x06]).ok_or("That isn't a zip file.")?;
    let entries = rd16(&buf, e + 10);
    let (cd_size, cd_off) = (rd32(&buf, e + 12), rd32(&buf, e + 16));
    if entries == 0xFFFF || cd_off == 0xFFFF_FFFF {
        return Err("It's too large.".into());
    }
    if cd_off + cd_size > len || cd_size > 64 * 1024 * 1024 {
        return Err("The zip file is damaged.".into());
    }
    f.seek(SeekFrom::Start(cd_off)).map_err(bad)?;
    let mut cd = vec![0u8; cd_size as usize];
    f.read_exact(&mut cd).map_err(bad)?;
    check_central(&cd, entries)
}

/// Unpack a checked zip into `to` with Windows' own `tar.exe`.
fn extract(zip: &Path, to: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    check_zip(zip)?;
    std::fs::create_dir_all(to).map_err(|_| "Couldn't make a folder to unpack into.".to_string())?;
    let tar = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("System32").join("tar.exe");
    let _ = std::process::Command::new(tar).arg("-xf").arg(zip).arg("-C").arg(to).creation_flags(0x0800_0000).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
    // Partial failures (a name Windows can't hold) still leave the rest usable.
    if std::fs::read_dir(to).map(|mut d| d.next().is_none()).unwrap_or(true) {
        return Err("Couldn't unpack the zip file.".into());
    }
    Ok(())
}

/// Images under `dir` (paths relative to `root`), and any zips inside.
fn walk(dir: &Path, root: &Path, out: &mut Vec<(PathBuf, PathBuf)>, zips: &mut Vec<PathBuf>, count: &mut usize) {
    use std::os::windows::fs::MetadataExt;
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name.eq_ignore_ascii_case("__MACOSX") {
            continue;
        }
        let p = e.path();
        let Ok(md) = std::fs::symlink_metadata(&p) else { continue };
        if md.file_type().is_symlink() || md.file_attributes() & 0x400 != 0 {
            continue; // links and junctions never followed
        }
        if md.is_dir() {
            walk(&p, root, out, zips, count);
            continue;
        }
        *count += 1;
        if *count > MAX_ENTRIES {
            return;
        }
        let ext = p.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
        let rel = p.strip_prefix(root).map(Path::to_path_buf).unwrap_or_else(|_| PathBuf::from(&name));
        if ext == "zip" {
            zips.push(p);
        } else if EXTS.contains(&ext.as_str()) && md.len() <= MAX_FILE && !junk(&rel) {
            out.push((p, rel));
        }
    }
}

// ---------------- the pipeline ----------------

fn pack_name(sources: &[PathBuf], root: &Path) -> String {
    let base = match sources {
        [one] if one.is_dir() || one.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")) => {
            let stem = one.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            let stem = if one.is_dir() { stem } else { one.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default() };
            stem.replace(['_', '-', '.'], " ").split_whitespace().collect::<Vec<_>>().join(" ")
        }
        _ => String::new(),
    };
    let base: String = base.chars().filter(|c| !"<>:\"/\\|?*".contains(*c)).collect::<String>().trim().to_string();
    let base = if base.is_empty() { "Imported icons".to_string() } else { base };
    (1..1000).map(|n| if n == 1 { base.clone() } else { format!("{base} {n}") }).find(|n| !root.join(n).exists()).unwrap_or(base)
}

/// Import on a worker thread; the result arrives as `sys::WM_APP_ICONPACK`
/// (Box<Result<Report, String>>).
pub fn spawn(paths: Vec<PathBuf>, apps: Vec<AppRef>) {
    std::thread::spawn(move || {
        crate::sys::com_mta();
        let r = match super::icons::root_dir() {
            Some(root) => run(&paths, &apps, &root),
            None => Err("Perch's data folder isn't available.".to_string()),
        };
        crate::sys::post(crate::sys::WM_APP_ICONPACK, r);
    });
}

/// Import `sources` (zips, folders, image files) as a new pack in `root`, matched against `apps`.
pub fn run(sources: &[PathBuf], apps: &[AppRef], root: &Path) -> Result<Report, String> {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let work = std::env::temp_dir().join(format!("perch-import-{}-{nanos}", std::process::id()));
    let r = run_in(sources, apps, root, &work);
    let _ = std::fs::remove_dir_all(&work);
    r
}

struct Cand {
    path: PathBuf,
    rel: PathBuf,
    label: String,
    variant: u8,
    app: Option<usize>,
    score: u8,
}

fn run_in(sources: &[PathBuf], apps: &[AppRef], root: &Path, work: &Path) -> Result<Report, String> {
    let (mut files, mut count) = (Vec::new(), 0usize);
    for (i, src) in sources.iter().enumerate() {
        let Ok(md) = std::fs::symlink_metadata(src) else { continue };
        let ext = src.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
        let mut zips = Vec::new();
        if md.is_dir() {
            walk(src, src, &mut files, &mut zips, &mut count);
        } else if ext == "zip" {
            let to = work.join(i.to_string());
            extract(src, &to)?;
            walk(&to, &to, &mut files, &mut zips, &mut count);
        } else if EXTS.contains(&ext.as_str()) {
            files.push((src.clone(), PathBuf::from(src.file_name().unwrap_or_default())));
        }
        // Zips inside: one level deep, same checks.
        for (n, z) in zips.into_iter().enumerate() {
            let to = work.join(format!("{i}-{n}"));
            if extract(&z, &to).is_ok() {
                walk(&to, &to, &mut files, &mut Vec::new(), &mut count);
            }
        }
        if count > MAX_ENTRIES {
            return Err(format!("It has more than {MAX_ENTRIES} files."));
        }
    }
    if files.is_empty() {
        return Err("No icons found (PNG, ICO, ICNS, JPEG …).".into());
    }
    let idx = index(apps);
    let mut cands: Vec<Cand> = files
        .into_iter()
        .map(|(path, rel)| {
            let label = name_of(&rel);
            let (app, score) = best(&label, &idx);
            Cand { variant: variant(&rel), path, rel, label, app, score }
        })
        .collect();
    // Per (app, dark): the plainest variant, then the best score.
    cands.sort_by_key(|c| (c.app, c.variant == 9, c.variant, std::cmp::Reverse(c.score)));
    let name = pack_name(sources, root);
    let dir = root.join(&name);
    std::fs::create_dir_all(dir.join("unmatched")).map_err(|_| "Couldn't create the pack folder.".to_string())?;
    let mut man = Manifest { name: Some(name.clone()), source: sources.first().map(|s| s.to_string_lossy().to_string()), ..Default::default() };
    let mut rep = Report { pack: name.clone(), ..Default::default() };
    let mut done = std::collections::HashSet::new();
    for c in &cands {
        let rel = c.rel.to_string_lossy().to_string();
        let dark = c.variant == 9;
        match c.app {
            Some(ai) if !done.contains(&(ai, dark)) => {
                let Some((w, h, px)) = load_icon(&c.path) else { continue };
                let app = &idx[ai].app;
                let file = format!("{}{}.png", file_key(app), if dark { ".dark" } else { "" });
                if !crate::sys::save_png(&dir.join(&file), w, h, &px) {
                    continue;
                }
                done.insert((ai, dark));
                if !dark && !app.name.is_empty() {
                    man.aliases.insert(app.name.to_lowercase(), file.clone());
                }
                if c.score < AUTO {
                    rep.check += 1;
                    man.review.push(Review { file, from: rel, label: c.label.clone(), app: app.id.clone(), app_name: app.name.clone(), score: c.score, dark });
                } else {
                    rep.auto += 1;
                }
            }
            Some(_) => {} // another variant of art already used
            None => {
                // Kept for the review list: icons can be given to any app later.
                let Some((w, h, px)) = load_icon(&c.path) else { continue };
                let file = spare_name(&dir, &c.label, dark);
                if file.is_empty() || !crate::sys::save_png(&dir.join(&file), w, h, &px) {
                    continue;
                }
                rep.unmatched += 1;
                man.review.push(Review { file, from: rel, label: c.label.clone(), score: c.score, dark, ..Default::default() });
            }
        }
    }
    if rep.auto + rep.check + rep.unmatched == 0 {
        let _ = std::fs::remove_dir_all(&dir);
        return Err("No usable icons found (they need to be at least 128 px and square).".into());
    }
    write_manifest(&dir, &man);
    Ok(rep)
}

/// A free `unmatched\<label>.png` name in `dir`.
fn spare_name(dir: &Path, label: &str, dark: bool) -> String {
    let stem = if label.is_empty() { "icon".to_string() } else { label.replace(' ', "-") };
    let suffix = if dark { ".dark" } else { "" };
    (1..1000).map(|n| if n == 1 { format!("unmatched\\{stem}{suffix}.png") } else { format!("unmatched\\{stem}-{n}{suffix}.png") }).find(|f| !dir.join(f).exists()).unwrap_or_default()
}

fn write_manifest(dir: &Path, man: &Manifest) {
    if let Ok(t) = serde_json::to_string_pretty(man) {
        let _ = std::fs::write(dir.join("manifest.json"), t);
    }
}

/// Review: give the image `file` of `pack` to `app` (or to nothing). Its art moves to the app's
/// file name (or into `unmatched\`) and the manifest follows. Its new file name if anything
/// changed.
pub fn assign(root: &Path, pack: &str, file: &str, app: Option<&AppRef>) -> Option<String> {
    if pack.is_empty() || pack.contains(['\\', '/']) || pack.contains("..") || file.contains("..") || file.contains(':') {
        return None;
    }
    let dir = root.join(pack);
    let mut man = manifest(&dir);
    let i = man.review.iter().position(|r| r.file == file)?;
    let r = man.review[i].clone();
    let src = dir.join(&r.file);
    let bytes = std::fs::read(&src).ok()?;
    let suffix = if r.dark { ".dark" } else { "" };
    let dest = match app {
        Some(a) => {
            let file = format!("{}{suffix}.png", file_key(a));
            // Art this app already had goes back to the unmatched tray.
            if file != r.file && dir.join(&file).exists() {
                let spare = spare_name(&dir, &clean(&a.name), r.dark);
                if std::fs::rename(dir.join(&file), dir.join(&spare)).is_ok() {
                    match man.review.iter_mut().find(|o| o.file == file) {
                        Some(o) => (o.file, o.app, o.app_name, o.score) = (spare, String::new(), String::new(), 0),
                        None => man.review.push(Review { file: spare, from: file.clone(), label: clean(&a.name), dark: r.dark, ..Default::default() }),
                    }
                }
                man.aliases.retain(|_, f| *f != file);
            }
            man.aliases.retain(|_, f| *f != r.file);
            if !r.dark && !a.name.is_empty() {
                man.aliases.insert(a.name.to_lowercase(), file.clone());
            }
            (file, a.id.clone(), a.name.clone(), 100)
        }
        None if r.file.starts_with("unmatched") => return None,
        None => {
            man.aliases.retain(|_, f| *f != r.file);
            (spare_name(&dir, &r.label, r.dark), String::new(), String::new(), 0)
        }
    };
    if dest.0.is_empty() || (dest.0 != r.file && std::fs::write(dir.join(&dest.0), &bytes).is_err()) {
        return None;
    }
    if dest.0 != r.file {
        let _ = std::fs::remove_file(&src);
    }
    let new = dest.0.clone();
    let e = &mut man.review[i];
    (e.file, e.app, e.app_name, e.score) = dest;
    write_manifest(&dir, &man);
    Some(new)
}

/// A pack's review list: guesses to check first, then unmatched art.
pub fn review(root: &Path, pack: &str) -> Vec<Review> {
    if pack.is_empty() || pack.contains(['\\', '/']) || pack.contains("..") {
        return Vec::new();
    }
    let mut v: Vec<Review> = manifest(&root.join(pack)).review.into_iter().filter(|r| r.score < 100).collect();
    v.sort_by_key(|r| (r.app.is_empty(), std::cmp::Reverse(r.score)));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apps() -> Vec<AppRef> {
        [
            ("MSEdge", "Microsoft Edge"),
            ("Microsoft.VisualStudioCode", "Visual Studio Code"),
            (r"{6D809377-6AF0-444B-8957-A3773F02200E}\Notepad++\notepad++.exe", "Notepad++"),
            ("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App", "Calculator"),
            ("Chrome", "Google Chrome"),
            ("Spotify", "Spotify"),
            ("Microsoft.Windows.Explorer", "File Explorer"),
            ("C:/Program Files/Affinity/Photo 2/Photo.exe", "Affinity Photo 2"),
        ]
        .iter()
        .map(|(id, name)| AppRef { id: id.to_string(), name: name.to_string() })
        .collect()
    }

    #[test]
    fn names_are_cleaned_of_versions_variants_and_noise() {
        assert_eq!(clean("Google Chrome 2"), "google chrome");
        assert_eq!(clean("safari-dark@2x"), "safari");
        assert_eq!(clean("VS_Code icon v3 copy"), "vs code");
        assert_eq!(clean("Notepad++ 512x512"), "notepad++");
        assert_eq!(name_of(Path::new(r"Pack\Light\Safari\icon.png")), "safari");
        assert_eq!(name_of(Path::new(r"Slack.app\Contents\Resources\AppIcon.icns")), "slack");
        assert_eq!(variant(Path::new(r"Pack\Dark\Spotify.png")), 9);
        assert_eq!(variant(Path::new(r"Pack\Liquid Glass\Spotify.png")), 2);
        assert_eq!(variant(Path::new(r"Pack\spotify-light.png")), 1);
        assert!(junk(Path::new("Preview.png")) && junk(Path::new("pack-cover.jpg")) && !junk(Path::new("Safari.png")));
    }

    #[test]
    fn matching_scores_ids_names_aliases_then_fuzzy() {
        let idx = index(&apps());
        let m = |n: &str| {
            let (i, s) = best(&clean(n), &idx);
            (i.map(|i| idx[i].app.name.clone()).unwrap_or_default(), s)
        };
        assert_eq!(m("msedge"), ("Microsoft Edge".into(), 100), "program id");
        assert_eq!(m("Microsoft Edge 2"), ("Microsoft Edge".into(), 90), "display name");
        assert_eq!(m("VS Code"), ("Visual Studio Code".into(), 85), "alias");
        assert_eq!(m("com.visualstudio.code"), ("Visual Studio Code".into(), 85), "Linux reverse-DNS name");
        assert_eq!(m("google-chrome"), ("Google Chrome".into(), 90));
        assert_eq!(m("Finder"), ("File Explorer".into(), 85), "Mac app → its Windows counterpart");
        assert_eq!(m("Calculator"), ("Calculator".into(), 90));
        assert_eq!(m("notepad++"), ("Notepad++".into(), 100));
        let (who, s) = m("Affinity Photo Beta");
        assert_eq!(who, "Affinity Photo 2");
        assert!((70..85).contains(&s), "fuzzy guess goes to Check: {s}");
        assert!(m("Mystery Tool").1 < FUZZY);
        assert_eq!(m("Word").0, "", "no Word installed: no wrong guess");
    }

    /// A stored (uncompressed) zip, enough for tar.exe and the checks.
    fn make_zip(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
        fn crc32(d: &[u8]) -> u32 {
            let mut c = !0u32;
            for &b in d {
                c ^= b as u32;
                for _ in 0..8 {
                    c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
                }
            }
            !c
        }
        let (mut out, mut cd) = (Vec::new(), Vec::new());
        for (name, data) in entries {
            let off = out.len() as u32;
            let crc = crc32(data);
            let n = name.as_bytes();
            let common = |v: &mut Vec<u8>| {
                v.extend(0u16.to_le_bytes()); // flags
                v.extend(0u16.to_le_bytes()); // stored
                v.extend(0u32.to_le_bytes()); // time, date
                v.extend(crc.to_le_bytes());
                v.extend((data.len() as u32).to_le_bytes());
                v.extend((data.len() as u32).to_le_bytes());
                v.extend((n.len() as u16).to_le_bytes());
                v.extend(0u16.to_le_bytes()); // extra
            };
            out.extend(0x0403_4b50u32.to_le_bytes());
            out.extend(20u16.to_le_bytes());
            common(&mut out);
            out.extend(n);
            out.extend(data);
            cd.extend(0x0201_4b50u32.to_le_bytes());
            cd.extend(20u16.to_le_bytes()); // made by (DOS)
            cd.extend(20u16.to_le_bytes());
            common(&mut cd);
            cd.extend([0u8; 6]); // comment len, disk, internal attrs
            cd.extend(0u32.to_le_bytes()); // external attrs
            cd.extend(off.to_le_bytes());
            cd.extend(n);
        }
        let cd_off = out.len() as u32;
        out.extend(&cd);
        out.extend(0x0605_4b50u32.to_le_bytes());
        out.extend([0u8; 4]);
        out.extend((entries.len() as u16).to_le_bytes());
        out.extend((entries.len() as u16).to_le_bytes());
        out.extend((cd.len() as u32).to_le_bytes());
        out.extend(cd_off.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out
    }

    /// A solid PNG, `side` px tall and `w_mul` × as wide.
    fn png(side: u32, w_mul: u32, dir: &Path) -> Vec<u8> {
        let (w, h) = (side * w_mul, side);
        let px: Vec<u8> = (0..w * h).flat_map(|_| [200u8, 80, 30, 255]).collect();
        let p = dir.join(format!("tmp-{side}-{w_mul}.png"));
        assert!(crate::sys::save_png(&p, w, h, &px));
        let b = std::fs::read(&p).unwrap();
        let _ = std::fs::remove_file(p);
        b
    }

    #[test]
    fn unsafe_zips_are_refused_before_unpacking() {
        let dir = std::env::temp_dir().join(format!("perch-zipcheck-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let z = dir.join("evil.zip");
        std::fs::write(&z, make_zip(&[("ok.png", vec![1]), ("../../evil.png", vec![2])])).unwrap();
        assert_eq!(check_zip(&z), Err("It contains unsafe file paths.".into()));
        std::fs::write(&z, make_zip(&[("C:/Windows/x.png", vec![1])])).unwrap();
        assert!(check_zip(&z).is_err());
        let many: Vec<(String, Vec<u8>)> = (0..=MAX_ENTRIES).map(|i| (format!("{i}.png"), Vec::new())).collect();
        let many: Vec<(&str, Vec<u8>)> = many.iter().map(|(n, d)| (n.as_str(), d.clone())).collect();
        std::fs::write(&z, make_zip(&many)).unwrap();
        assert!(check_zip(&z).unwrap_err().contains("more than"));
        std::fs::write(&z, b"not a zip").unwrap();
        assert!(check_zip(&z).is_err());
        std::fs::write(&z, make_zip(&[("a/b.png", vec![1, 2, 3])])).unwrap();
        assert_eq!(check_zip(&z), Ok(()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn icns_gives_its_largest_png() {
        let small = b"\x89PNGsmall".to_vec();
        let big = b"\x89PNGbigger-one".to_vec();
        let rle = b"rle-data".to_vec();
        let mut f = b"icns\0\0\0\0".to_vec();
        for (t, d) in [(b"ic07", &small), (b"it32", &rle), (b"ic10", &big)] {
            f.extend(t);
            f.extend(((d.len() + 8) as u32).to_be_bytes());
            f.extend(d);
        }
        assert_eq!(icns_png(&f), Some(&big[..]));
        assert_eq!(icns_png(b"nope"), None);
    }

    /// Live check: import a demo pack into `%APPDATA%\Perch\icons` for apps named in
    /// PERCH_DEMO_APPS ("id=name;…"). Run only with an isolated APPDATA:
    /// `cargo test --release demo_pack_into_appdata -- --ignored`.
    #[test]
    #[ignore]
    fn demo_pack_into_appdata() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let appdata = std::env::var("APPDATA").unwrap();
        assert!(appdata.to_lowercase().contains("perch-live"), "refusing to write outside an isolated APPDATA: {appdata}");
        let apps: Vec<AppRef> = std::env::var("PERCH_DEMO_APPS").unwrap_or_default().split(';').filter_map(|p| p.split_once('=')).map(|(id, name)| AppRef { id: id.into(), name: name.into() }).collect();
        let base = std::env::temp_dir().join("perch-demo-pack");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        // Rounded-square art in a few colours, named the way downloads name them.
        let art = |rgb: [u8; 3]| {
            let n = 256u32;
            let px: Vec<u8> = (0..n * n)
                .flat_map(|i| {
                    let (x, y) = ((i % n) as f32 - 127.5, (i / n) as f32 - 127.5);
                    let d = (x.abs() - 70.0).max(0.0).hypot((y.abs() - 70.0).max(0.0));
                    let a = (56.0 - d).clamp(0.0, 1.0);
                    let k = a * (0.75 + 0.25 * (1.0 - (y + 127.5) / 256.0));
                    [(rgb[2] as f32 * k) as u8, (rgb[1] as f32 * k) as u8, (rgb[0] as f32 * k) as u8, (255.0 * a) as u8]
                })
                .collect();
            let p = base.join("tmp.png");
            assert!(crate::sys::save_png(&p, n, n, &px));
            std::fs::read(&p).unwrap()
        };
        let colours = [[255, 94, 58], [52, 199, 89], [0, 122, 255], [175, 82, 222], [255, 204, 0], [90, 200, 250], [255, 45, 85], [88, 86, 214]];
        let mut entries: Vec<(String, Vec<u8>)> = apps.iter().enumerate().map(|(i, a)| (format!("Demo Icons/Light/{} icon.png", a.name), art(colours[i % colours.len()]))).collect();
        if let Some(a) = apps.first() {
            entries.push((format!("Demo Icons/Dark/{}.png", a.name), art([40, 40, 46])));
        }
        entries.push(("Demo Icons/Mystery Tool.png".into(), art([142, 142, 147])));
        entries.push(("Demo Icons/Preview.png".into(), art([0, 0, 0])));
        let refs: Vec<(&str, Vec<u8>)> = entries.iter().map(|(n, d)| (n.as_str(), d.clone())).collect();
        let zip = base.join("Demo_Icons-v1.zip");
        std::fs::write(&zip, make_zip(&refs)).unwrap();
        let root = super::super::icons::root_dir().unwrap();
        let r = run(&[zip], &apps, &root).expect("imports");
        println!("{r:?}");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A messy real-world-style download: names not ids, Light / Dark folders, `__MACOSX` junk, a
    /// wide preview, a tiny icon, an ICNS, a nested zip, art for an app that isn't installed.
    #[test]
    fn a_messy_zip_becomes_a_matched_pack() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let base = std::env::temp_dir().join(format!("perch-import-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let icon = png(256, 1, &base);
        let wide = png(256, 3, &base);
        let tiny = png(64, 1, &base);
        let mut icns = b"icns".to_vec();
        icns.extend(((8 + 8 + icon.len()) as u32).to_be_bytes());
        icns.extend(b"ic08");
        icns.extend(((8 + icon.len()) as u32).to_be_bytes());
        icns.extend(&icon);
        let inner = make_zip(&[("Calculator.png", icon.clone())]);
        let zip = make_zip(&[
            ("Tahoe Icons/Light/Microsoft Edge.png", icon.clone()),
            ("Tahoe Icons/Dark/Microsoft Edge.png", icon.clone()),
            ("__MACOSX/Tahoe Icons/._Microsoft Edge.png", vec![0, 1, 2]),
            ("Tahoe Icons/Preview.png", wide.clone()),
            ("Tahoe Icons/Wide Art.png", wide),
            ("Tahoe Icons/Spotify copy.png", icon.clone()),
            ("Tahoe Icons/Notepad++.png", tiny),
            ("Tahoe Icons/VS Code.icns", icns),
            ("Tahoe Icons/Affinity Photo Beta.png", icon.clone()),
            ("Tahoe Icons/Mystery Tool.png", icon.clone()),
            ("Tahoe Icons/more.zip", inner),
            ("Tahoe Icons/README.txt", b"hello".to_vec()),
        ]);
        let src = base.join("Tahoe_Icons-v2.zip");
        std::fs::write(&src, zip).unwrap();
        let root = base.join("icons");
        let r = run(std::slice::from_ref(&src), &apps(), &root).expect("imports");
        assert_eq!(r.pack, "Tahoe Icons v2");
        let dir = root.join(&r.pack);
        assert!(dir.join("msedge.png").is_file() && dir.join("msedge.dark.png").is_file(), "light and dark art");
        assert!(dir.join("spotify.png").is_file());
        assert!(dir.join("microsoft.windowscalculator_8wekyb3d8bbwe_app.png").is_file(), "from the nested zip");
        assert!(dir.join("microsoft.visualstudiocode.png").is_file(), "ICNS via alias");
        assert!(!dir.join("notepad++.png").exists(), "too small to be an icon");
        assert_eq!((r.auto, r.check, r.unmatched), (5, 1, 1), "{r:?}");
        let names: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_lowercase()).collect();
        assert!(!names.iter().any(|n| n.contains("preview") || n.contains("wide") || n.starts_with("._")), "{names:?}");
        // The pack loads and the dock finds the art by id, by name and in dark mode.
        let p = super::super::icons::load_dir(&dir).unwrap();
        assert!(p.find("MSEdge", "", false).is_some_and(|f| f.ends_with("msedge.png")));
        assert!(p.find("MSEdge", "", true).is_some_and(|f| f.ends_with("msedge.dark.png")));
        assert!(p.find(r"C:\x\msedge.exe", "Microsoft Edge", false).is_some(), "a running Edge, found by program name");
        assert!(p.find(r"C:\x\code.exe", "Visual Studio Code", false).is_some_and(|f| f.ends_with("microsoft.visualstudiocode.png")), "and by display name");
        // Review: Affinity to check, Mystery unmatched; give Mystery to Spotify, Affinity to nothing.
        let rv = review(&root, &r.pack);
        assert_eq!(rv.len(), 2, "{rv:?}");
        assert_eq!(rv[0].app_name, "Affinity Photo 2");
        assert_eq!(rv[1].label, "mystery tool");
        let spotify = apps().into_iter().find(|a| a.name == "Spotify").unwrap();
        assert_eq!(assign(&root, &r.pack, &rv[1].file, Some(&spotify)).as_deref(), Some("spotify.png"));
        assert!(dir.join("spotify.png").is_file());
        assert_eq!(std::fs::read_dir(dir.join("unmatched")).unwrap().count(), 1, "the old Spotify art went to the tray");
        assert!(assign(&root, &r.pack, &rv[0].file, None).is_some_and(|f| f.starts_with("unmatched")));
        assert!(!dir.join("photo.png").exists());
        let after = review(&root, &r.pack);
        assert_eq!(after.iter().filter(|r| r.app.is_empty()).count(), 2, "{after:?}");
        assert!(assign(&root, "..", "x", None).is_none());
        let _ = std::fs::remove_dir_all(&base);
    }
}
