//! Downloads module: watches the user's Downloads folder. Browsers write to a partial file
//! (`.crdownload` for Chrome/Edge/Brave/Opera, `.part` for Firefox) and rename it when done, so
//! in-progress downloads, their speed and completion are all visible without hooking a browser.
//! The total size isn't known that way, so progress is shown as bytes and speed, never a fake %.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use crate::sys;

#[derive(Clone, Debug, PartialEq)]
pub struct Active {
    pub name: String,
    pub path: String,
    pub bytes: u64,
    /// Bytes per second since the previous look (0 until there is one).
    pub rate: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Done {
    pub path: String,
    pub size: u64,
    /// Unix ms of the last write.
    pub at: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub active: Vec<Active>,
    pub recent: Vec<Done>,
}

const PARTIAL: [&str; 4] = ["crdownload", "part", "partial", "download"];

pub fn is_partial(p: &Path) -> bool {
    p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).is_some_and(|e| PARTIAL.contains(&e.as_str()))
}

/// The user's Downloads folder.
pub fn folder() -> Option<PathBuf> {
    use windows::Win32::UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath, KNOWN_FOLDER_FLAG};
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Downloads, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let s = p.to_string().unwrap_or_default();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
        (!s.is_empty()).then(|| PathBuf::from(s))
    }
}

/// One look at the folder. `prev` gives speeds; `elapsed` is the time since it.
pub fn scan(dir: &Path, prev: &Snapshot, elapsed: Duration) -> Snapshot {
    let mut snap = Snapshot::default();
    let Ok(rd) = std::fs::read_dir(dir) else { return snap };
    let mut done = Vec::new();
    let mut partial_stems: Vec<String> = Vec::new();
    for e in rd.flatten() {
        let Ok(m) = e.metadata() else { continue };
        if !m.is_file() {
            continue;
        }
        let path = e.path();
        let ps = path.to_string_lossy().into_owned();
        if is_partial(&path) {
            let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            // Chrome names a brand-new download "Unconfirmed 12345.crdownload" until the name is known.
            let name = if stem.starts_with("Unconfirmed ") { "Starting…".to_string() } else { stem.clone() };
            let rate = prev.active.iter().find(|a| a.path == ps).map_or(0.0, |a| m.len().saturating_sub(a.bytes) as f64 / elapsed.as_secs_f64().max(0.2));
            partial_stems.push(stem.to_lowercase());
            snap.active.push(Active { name, path: ps, bytes: m.len(), rate });
        } else {
            let at = m.modified().ok().and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as i64);
            let name = path.file_name().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
            if name == "desktop.ini" || name.starts_with('~') {
                continue;
            }
            done.push((Done { path: ps, size: m.len(), at }, name));
        }
    }
    // Firefox makes an empty placeholder with the final name while the .part grows: not done yet.
    done.retain(|(d, name)| !(d.size == 0 && partial_stems.iter().any(|s| s == name)));
    done.sort_by_key(|(d, _)| std::cmp::Reverse(d.at));
    snap.recent = done.into_iter().take(30).map(|(d, _)| d).collect();
    snap.active.sort_by(|a, b| a.path.cmp(&b.path));
    snap
}

/// Watch forever on a background thread: asleep in the kernel until the folder changes, then
/// once a second while anything is downloading (for speed). Posts `Box<Snapshot>` as
/// WM_APP_DOWNLOADS whenever it differs from the last one.
pub fn watch() {
    use windows::Win32::Storage::FileSystem::{FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_SIZE};
    use windows::Win32::System::Threading::{WaitForSingleObject, INFINITE};
    std::thread::spawn(|| unsafe {
        let Some(dir) = folder() else { return };
        let Ok(h) = FindFirstChangeNotificationW(&windows::core::HSTRING::from(dir.as_os_str()), false, FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_SIZE) else { return };
        let mut last = Snapshot::default();
        let mut at = Instant::now();
        let mut first = true;
        loop {
            let snap = scan(&dir, &last, at.elapsed());
            at = Instant::now();
            if first || snap != last {
                first = false;
                sys::post(sys::WM_APP_DOWNLOADS, snap.clone());
            }
            let busy = !snap.active.is_empty();
            last = snap;
            let r = WaitForSingleObject(h, if busy { 1000 } else { INFINITE });
            if r.0 == 0 && FindNextChangeNotification(h).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(150)); // coalesce a burst of writes
        }
        let _ = FindCloseChangeNotification(h);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partials_are_in_progress_and_placeholders_wait() {
        let dir = std::env::temp_dir().join(format!("islet-dl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("movie.mp4.part"), vec![0u8; 1000]).unwrap();
        std::fs::write(dir.join("movie.mp4"), b"").unwrap(); // Firefox placeholder
        std::fs::write(dir.join("Unconfirmed 1234.crdownload"), vec![0u8; 10]).unwrap();
        std::fs::write(dir.join("report.pdf"), vec![1u8; 42]).unwrap();
        let s1 = scan(&dir, &Snapshot::default(), Duration::from_secs(1));
        assert_eq!(s1.active.len(), 2);
        assert!(s1.active.iter().any(|a| a.name == "Starting…"));
        assert_eq!(s1.recent.len(), 1, "placeholder hidden: {:?}", s1.recent);
        assert!(s1.recent[0].path.ends_with("report.pdf"));
        std::fs::write(dir.join("movie.mp4.part"), vec![0u8; 3000]).unwrap();
        let s2 = scan(&dir, &s1, Duration::from_secs(1));
        let mv = s2.active.iter().find(|a| a.name == "movie.mp4").unwrap();
        assert!((mv.rate - 2000.0).abs() < 1.0, "speed from growth: {}", mv.rate);
        // Finished: the partial is gone and the real file has its bytes.
        std::fs::remove_file(dir.join("movie.mp4.part")).unwrap();
        std::fs::write(dir.join("movie.mp4"), vec![0u8; 3000]).unwrap();
        let s3 = scan(&dir, &s2, Duration::from_secs(1));
        assert!(s3.recent.iter().any(|d| d.path.ends_with("movie.mp4") && d.size == 3000));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
