//! An app's jump list, as the taskbar shows it on right-click: its tasks ("New window", "New
//! InPrivate window" …) and its own categories ("Most visited" …).
//!
//! Apps hand them to Windows (ICustomDestinationList), which keeps one file per app in
//! `Recent\CustomDestinations`. Layout: version, category count, then categories, each a type
//! (0 custom with a name, 1 known: Frequent / Recent, 2 tasks), an entry count for 0 and 2, and
//! entries: the ShellLink CLSID followed by a persisted shell link, whose length only the
//! ShellLink object itself knows — so the system's own loader reads each one off the stream.

use std::path::Path;

use windows::core::{Interface, GUID, PCWSTR};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, IPersistStream, IStream, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{IShellLinkW, SHCreateMemStream, SHLoadIndirectString, ShellExecuteW, ShellLink};

#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    pub title: String,
    pub path: String,
    pub args: String,
    pub dir: String,
    /// The app's own category ("Most visited"); None for its tasks.
    pub category: Option<String>,
}

/// CLSID_ShellLink {00021401-0000-0000-C000-000000000046} as stored on disk (GUID byte order).
const LINK_CLSID: [u8; 16] = [0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46];
const FOOTER: u32 = 0xBABF_FBAB;
const PKEY_TITLE: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xf29f85e0_4ff9_1068_ab91_08002b27b3d9), pid: 2 };
const PKEY_SEPARATOR: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3), pid: 6 };

/// Jump list entries for an app known by `ids` (its AppUserModelIDs: the dock item's, its
/// windows') or, failing those, its program `exe`: the app's categories (a few each), then its
/// tasks, as on the taskbar. Empty if it keeps none, or hasn't run yet (apps write theirs when
/// they start).
pub fn for_app(ids: &[String], exe: Option<&str>) -> Vec<Task> {
    let Ok(appdata) = std::env::var("APPDATA") else { return Vec::new() };
    let dir = Path::new(&appdata).join(r"Microsoft\Windows\Recent\CustomDestinations");
    let read = |p: &Path| std::fs::metadata(p).ok().filter(|m| m.len() < 4 << 20).and_then(|_| std::fs::read(p).ok()).map(|b| parse(&b)).unwrap_or_default();
    // Windows names each app's file after a hash of its AppUserModelID: exact.
    let mut all: Vec<Task> = ids.iter().map(|id| read(&dir.join(format!("{:x}.customDestinations-ms", appid_hash(id))))).find(|t| !t.is_empty()).unwrap_or_default();
    if all.is_empty() {
        // An app without its own id: the newest file whose links start its program (older ones
        // can be left over from other installs or profiles).
        let Some(exe) = exe else { return Vec::new() };
        let Ok(rd) = std::fs::read_dir(&dir) else { return Vec::new() };
        let mut files: Vec<(std::time::SystemTime, std::path::PathBuf)> = rd.flatten().filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))).collect();
        files.sort_by_key(|f| std::cmp::Reverse(f.0));
        all = files.iter().take(400).map(|(_, p)| read(p)).find(|t| t.iter().any(|t| belongs(&t.path, exe))).unwrap_or_default();
    }
    let mut out: Vec<Task> = Vec::new();
    for t in all.iter().filter(|t| t.category.is_some()) {
        if out.iter().filter(|c| c.category == t.category).count() < 5 {
            out.push(t.clone());
        }
    }
    out.extend(all.into_iter().filter(|t| t.category.is_none()).take(12));
    out
}

/// The jump list file name for an AppUserModelID: CRC-64 (reflected Jones polynomial, no final
/// xor) of the upper-cased id in UTF-16LE.
pub fn appid_hash(id: &str) -> u64 {
    let mut crc = u64::MAX;
    for u in id.to_uppercase().encode_utf16() {
        for b in u.to_le_bytes() {
            crc ^= b as u64;
            for _ in 0..8 {
                crc = if crc & 1 != 0 { (crc >> 1) ^ 0x92C6_4265_D321_39A4 } else { crc >> 1 };
            }
        }
    }
    crc
}

/// A link to `target` is the app at `exe`'s: the same program, one beside it, or a launcher
/// one folder up (Discord, Slack and other Squirrel apps start through `..\Update.exe`).
fn belongs(target: &str, exe: &str) -> bool {
    let (t, e) = (target.to_lowercase(), exe.to_lowercase());
    if t.is_empty() || e.is_empty() {
        return false;
    }
    if t == e {
        return true;
    }
    let (tp, ep) = (Path::new(&t), Path::new(&e));
    let (Some(td), Some(ed)) = (tp.parent(), ep.parent()) else { return false };
    td == ed || (ed.parent() == Some(td) && tp.file_name().is_some_and(|n| n == "update.exe"))
}

/// Every entry in one file (see the module notes). Stops quietly at anything unexpected.
pub fn parse(bytes: &[u8]) -> Vec<Task> {
    let mut out = Vec::new();
    let Some(s) = (unsafe { SHCreateMemStream(Some(bytes)) }) else { return out };
    let (Some(_version), Some(cats), Some(_)) = (read_u32(&s), read_u32(&s), read_u32(&s)) else { return out };
    for _ in 0..cats.min(64) {
        let (name, count) = match read_u32(&s) {
            Some(0) => {
                let Some(len) = read(&s, 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize) else { break };
                let Some(raw) = read(&s, len * 2) else { break };
                let w: Vec<u16> = raw.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                let Some(n) = read_u32(&s) else { break };
                (Some(indirect(&String::from_utf16_lossy(&w))), n)
            }
            // Frequent / Recent: the app's documents, which Windows keeps elsewhere.
            Some(1) => (None, read_u32(&s).map(|_| 0).unwrap_or(0)),
            Some(2) => {
                let Some(n) = read_u32(&s) else { break };
                (None, n)
            }
            _ => break,
        };
        for _ in 0..count.min(256) {
            // Only shell links say how long they are (by loading); anything else ends the read.
            if read(&s, 16).as_deref() != Some(&LINK_CLSID[..]) {
                return out;
            }
            match load_link(&s) {
                Some(Some(mut t)) => {
                    t.category = name.clone();
                    out.push(t);
                }
                Some(None) => {} // a separator, or nothing to show
                None => return out,
            }
        }
        if read_u32(&s) != Some(FOOTER) {
            break;
        }
    }
    out
}

fn read(s: &IStream, len: usize) -> Option<Vec<u8>> {
    let mut b = vec![0u8; len];
    let mut n = 0u32;
    unsafe { s.Read(b.as_mut_ptr() as _, len as u32, Some(&mut n)).ok().ok()? };
    (n as usize == len).then_some(b)
}

fn read_u32(s: &IStream) -> Option<u32> {
    read(s, 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// One persisted shell link at the stream's position, which it moves past. Outer None: the
/// stream can't be read further; inner None: nothing to show (a separator, no title or target).
fn load_link(s: &IStream) -> Option<Option<Task>> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        link.cast::<IPersistStream>().ok()?.Load(s).ok()?;
        let store: Option<IPropertyStore> = link.cast().ok();
        let prop = |k: PROPERTYKEY| -> String {
            let Some(v) = store.as_ref().and_then(|st| st.GetValue(&k).ok()) else { return String::new() };
            let Ok(p) = PropVariantToStringAlloc(&v) else { return String::new() };
            let t = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as _));
            t
        };
        let mut buf = [0u16; 1024];
        let text = |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]);
        let path = if link.GetPath(&mut buf, std::ptr::null_mut(), 0).is_ok() { text(&buf) } else { String::new() };
        let args = if link.GetArguments(&mut buf).is_ok() { text(&buf) } else { String::new() };
        let dir = if link.GetWorkingDirectory(&mut buf).is_ok() { text(&buf) } else { String::new() };
        let sep = prop(PKEY_SEPARATOR);
        let title = indirect(&prop(PKEY_TITLE));
        if sep == "1" || sep.eq_ignore_ascii_case("true") || title.trim().is_empty() || path.is_empty() {
            return Some(None);
        }
        Some(Some(Task { title, path, args, dir, category: None }))
    }
}

/// "@C:\…\app.dll,-123" style names resolved to text; anything else as it is.
fn indirect(s: &str) -> String {
    if !s.starts_with('@') {
        return s.to_string();
    }
    let src: Vec<u16> = s.encode_utf16().chain(Some(0)).collect();
    let mut out = [0u16; 512];
    match unsafe { SHLoadIndirectString(PCWSTR(src.as_ptr()), &mut out, None) } {
        Ok(()) => String::from_utf16_lossy(&out[..out.iter().position(|&c| c == 0).unwrap_or(0)]),
        Err(_) => String::new(),
    }
}

/// Run a task the way the taskbar does: its program with its arguments, in its folder.
pub fn run(t: &Task) -> bool {
    let w = |s: &str| -> Vec<u16> { s.encode_utf16().chain(Some(0)).collect() };
    let (path, args, dir) = (w(&t.path), w(&t.args), w(&t.dir));
    let opt = |s: &str, v: &Vec<u16>| if s.is_empty() { PCWSTR::null() } else { PCWSTR(v.as_ptr()) };
    let r = unsafe { ShellExecuteW(None, PCWSTR::null(), PCWSTR(path.as_ptr()), opt(&t.args, &args), opt(&t.dir, &dir), windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL) };
    r.0 as isize > 32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_belong_to_their_program_or_its_launcher() {
        let brave = r"c:\program files\bravesoftware\brave-browser\application\brave.exe";
        assert!(belongs(r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe", brave));
        assert!(belongs(r"C:\Program Files\BraveSoftware\Brave-Browser\Application\chrome_proxy.exe", brave), "a helper beside it");
        assert!(!belongs(r"C:\Program Files\Google\Chrome\Application\chrome.exe", brave));
        let discord = r"c:\users\u\appdata\local\discord\app-1.0.9\discord.exe";
        assert!(belongs(r"C:\Users\u\AppData\Local\Discord\Update.exe", discord), "Squirrel launcher");
        assert!(!belongs(r"C:\Users\u\AppData\Local\Discord\Other.exe", discord));
        assert!(!belongs("", discord));
    }

    #[test]
    fn file_names_follow_the_app_id() {
        // Checked against the files Windows wrote for these apps.
        assert_eq!(format!("{:x}", appid_hash("MSEdge")), "ccba5a5986c77e43");
        assert_eq!(format!("{:x}", appid_hash("Brave")), "407962ce3d4220f");
        assert_eq!(appid_hash("Microsoft.VisualStudioCode"), appid_hash("microsoft.visualstudiocode"));
    }

    #[test]
    fn junk_files_parse_to_nothing() {
        assert!(parse(&[]).is_empty());
        assert!(parse(&[2, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0, 9, 9, 9, 9]).is_empty());
        let mut v = vec![2, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0];
        v.extend([0xAA; 16]); // not a shell link
        assert!(parse(&v).is_empty());
    }

    /// Prints what this PC's jump lists hold (by hand: `-- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn dump_local_jump_lists() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        }
        let dir = Path::new(&std::env::var("APPDATA").unwrap()).join(r"Microsoft\Windows\Recent\CustomDestinations");
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let t = parse(&std::fs::read(e.path()).unwrap());
            if !t.is_empty() {
                println!("{}", e.file_name().to_string_lossy());
                for x in t {
                    println!("   [{}] {} -> {} {}", x.category.as_deref().unwrap_or("Tasks"), x.title, x.path, x.args);
                }
            }
        }
    }
}
