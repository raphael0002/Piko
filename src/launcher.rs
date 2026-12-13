//! Launcher and Workspaces. Apps come from the shell's own Apps folder (`shell:AppsFolder`), the
//! same list Start uses: desktop programs and Store apps alike, each with its AppUserModelID.
//! Launching goes through the shell (`shell:AppsFolder\<id>`), never a command line.

use windows::core::HSTRING;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::*;

use crate::sys;

#[derive(Clone, Debug, PartialEq)]
pub struct AppEntry {
    pub name: String,
    /// AppUserModelID (or the shell's parsing name for the item).
    pub id: String,
}

/// Enumerate on a background thread; posts `Box<Vec<AppEntry>>` as WM_APP_APPS.
pub fn scan() {
    std::thread::spawn(|| {
        sys::com_mta();
        sys::post(sys::WM_APP_APPS, list());
    });
}

pub(crate) fn list() -> Vec<AppEntry> {
    let mut out = Vec::new();
    unsafe {
        let Ok(folder) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from("shell:AppsFolder"), None) else { return out };
        let Ok(items) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else { return out };
        loop {
            let mut got = [None];
            let mut n = 0u32;
            if items.Next(&mut got, Some(&mut n)).is_err() || n == 0 {
                break;
            }
            let Some(item) = got[0].take() else { break };
            let name = display(&item, SIGDN_NORMALDISPLAY);
            let id = display(&item, SIGDN_PARENTRELATIVEPARSING);
            if name.is_empty() || id.is_empty() || noise(&name) || not_app(&id) {
                continue;
            }
            out.push(AppEntry { name, id });
        }
    }
    out.sort_by_cached_key(|a| a.name.to_lowercase());
    out.dedup_by(|a, b| a.id == b.id);
    out
}

fn display(item: &IShellItem, kind: SIGDN) -> String {
    unsafe {
        match item.GetDisplayName(kind) {
            Ok(p) => {
                let s = p.to_string().unwrap_or_default();
                CoTaskMemFree(Some(p.0 as _));
                s
            }
            Err(_) => String::new(),
        }
    }
}

/// The name Start shows for the app `id`.
pub fn name_of(id: &str) -> Option<String> {
    let item = unsafe { SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(shell_path(id)), None) }.ok()?;
    Some(display(&item, SIGDN_NORMALDISPLAY)).filter(|n| !n.is_empty())
}

/// Uninstallers, readmes and help links clutter Start's folder; they're not apps.
fn noise(name: &str) -> bool {
    let l = name.to_lowercase();
    ["uninstall", "readme", "read me", "release notes", "help", "website", "documentation", "license"].iter().any(|w| l.contains(w))
}

/// Start also lists documents and web links (a toolkit's samples page, an installer's notes, a
/// support site): `id` is one of those, not an app.
fn not_app(id: &str) -> bool {
    let l = id.to_lowercase();
    let docs = [".url", ".txt", ".chm", ".pdf", ".htm", ".html", ".md", ".rtf", ".doc", ".docx", ".hlp", ".xml", ".log", ".ini"];
    l.starts_with("http://") || l.starts_with("https://") || docs.iter().any(|e| l.ends_with(e))
}

/// The shell path for an app (thumbnail source and launch target).
pub fn shell_path(id: &str) -> String {
    format!("shell:AppsFolder\\{id}")
}

/// Open the app the way Start does.
pub fn launch(id: &str) -> bool {
    open(&shell_path(id))
}

fn open(target: &str) -> bool {
    unsafe {
        let r = ShellExecuteW(None, windows::core::w!("open"), &HSTRING::from(target), None, None, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL);
        r.0 as isize > 32
    }
}

/// Search: prefix of the name or of a word in it ranks first, then substring; frequent apps
/// first within a rank. Empty query: nothing (the page shows pinned apps instead).
pub fn search<'a>(apps: &'a [AppEntry], q: &str, uses: &std::collections::BTreeMap<String, u32>) -> Vec<&'a AppEntry> {
    let q = q.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let mut hits: Vec<(u8, u32, &AppEntry)> = apps
        .iter()
        .filter_map(|a| {
            let n = a.name.to_lowercase();
            let rank = if n.starts_with(&q) {
                0
            } else if n.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(&q)) {
                1
            } else if n.contains(&q) {
                2
            } else if initials(&n).starts_with(&q) {
                3 // "vsc" → Visual Studio Code
            } else {
                return None;
            };
            Some((rank, uses.get(&a.id).copied().unwrap_or(0), a))
        })
        .collect();
    hits.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.name.len().cmp(&b.2.name.len())));
    hits.into_iter().map(|h| h.2).collect()
}

fn initials(name: &str) -> String {
    name.split(|c: char| !c.is_alphanumeric()).filter_map(|w| w.chars().next()).collect()
}

// ---------------- workspaces ----------------

/// Programs behind the visible app windows right now (deduplicated, Piko itself excluded):
/// what "Save open apps" stores.
pub fn open_apps() -> Vec<String> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::*;
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> BOOL {
        let out = unsafe { &mut *(lp.0 as *mut Vec<String>) };
        unsafe {
            let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
            let visible = IsWindowVisible(h).as_bool() && GetWindowTextLengthW(h) > 0;
            let tool = ex & WS_EX_TOOLWINDOW.0 != 0;
            let owned = GetWindow(h, GW_OWNER).is_ok_and(|o| !o.0.is_null());
            if visible && !tool && !owned {
                if let Some(p) = sys::window_exe(h) {
                    let l = p.to_lowercase();
                    let shell = ["\\explorer.exe", "\\piko.exe", "\\piko.exe", "applicationframehost.exe", "\\textinputhost.exe", "\\shellexperiencehost.exe", "\\searchhost.exe", "\\startmenuexperiencehost.exe"].iter().any(|s| l.ends_with(s));
                    if !shell && !out.iter().any(|x| x.eq_ignore_ascii_case(&p)) {
                        out.push(p);
                    }
                }
            }
        }
        BOOL(1)
    }
    let mut out: Vec<String> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

/// Launch every app of a workspace that isn't running yet. Returns (started, failed names).
pub fn launch_workspace(apps: &[String]) -> (usize, Vec<String>) {
    let running = sys::running_exes();
    let mut started = 0;
    let mut failed = Vec::new();
    for p in apps {
        if running.iter().any(|r| r.eq_ignore_ascii_case(p)) {
            started += 1; // already open counts as ready
            continue;
        }
        if std::path::Path::new(p).exists() && open(p) {
            started += 1;
        } else {
            failed.push(std::path::Path::new(p).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| p.clone()));
        }
    }
    (started, failed)
}

/// Friendly name for a program path ("C:\…\Code.exe" → "Code").
pub fn exe_name(p: &str) -> String {
    std::path::Path::new(p).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(n: &str) -> AppEntry {
        AppEntry { name: n.into(), id: n.into() }
    }

    #[test]
    fn search_ranks_prefix_then_words_then_substring() {
        let apps = vec![app("Visual Studio Code"), app("Code Writer"), app("Calculator"), app("Barcode Scanner"), app("Uninstall Thing")];
        let uses = Default::default();
        let r: Vec<&str> = search(&apps, "code", &uses).iter().map(|a| a.name.as_str()).collect();
        assert_eq!(r, ["Code Writer", "Visual Studio Code", "Barcode Scanner"]);
        let r: Vec<&str> = search(&apps, "vsc", &uses).iter().map(|a| a.name.as_str()).collect();
        assert_eq!(r, ["Visual Studio Code"], "initials");
        assert!(search(&apps, "  ", &uses).is_empty());
    }

    #[test]
    fn frequent_apps_win_ties() {
        let apps = vec![app("Chrome"), app("Chess")];
        let mut uses = std::collections::BTreeMap::new();
        uses.insert("Chess".to_string(), 5);
        let r: Vec<&str> = search(&apps, "ch", &uses).iter().map(|a| a.name.as_str()).collect();
        assert_eq!(r, ["Chess", "Chrome"]);
    }

    #[test]
    fn clutter_is_not_an_app() {
        assert!(noise("Uninstall Foo"));
        assert!(noise("Foo Website"));
        assert!(!noise("Firefox"));
        assert!(not_app(r"{7C5A40EF-A0FB-4BFC-874A-C0F2E0B9FA8E}\Windows Kits\10\Shortcuts\DesktopAppsSamples.url"));
        assert!(not_app(r"{6D809377-6AF0-444B-8957-A3773F02200E}\WinRAR\WhatsNew.txt"));
        assert!(not_app("https://www.razer.com/cortex"));
        assert!(!not_app(r"{6D809377-6AF0-444B-8957-A3773F02200E}\WinRAR\WinRAR.exe"));
        assert!(!not_app("5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App"));
        assert!(!not_app(r"{6D809377-6AF0-444B-8957-A3773F02200E}\PostgreSQL\18\scripts\runpsql.bat"), "a script runs");
    }
}
