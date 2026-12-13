//! Which app a window belongs to, and the dock's view of running apps.
//!
//! An app is identified the way the shell identifies it: its AppUserModelID when the window
//! carries one (Store apps, and desktop apps that set it, like Chrome or Explorer), otherwise the
//! program's path. Pinned items store the id the shell's Apps folder gives (`launcher`), which for
//! desktop apps without an AUMID is a known-folder path like `{6D809377-…}\App\app.exe`; `expand`
//! turns that into a real path so it can be compared with the window's program.

use windows::core::{GUID, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, PROPERTYKEY};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::{SHGetKnownFolderPath, KNOWN_FOLDER_FLAG};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::sys;

/// System.AppUserModel.ID and System.Link.TargetParsingPath (propkey.h).
pub const PKEY_LINK_TARGET_PARSING_PATH: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xB9B4B3FC_2B51_4A42_B5D8_324146AFCF25), pid: 2 };
pub const PKEY_APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3), pid: 5 };

/// The app behind one window.
#[derive(Clone, Debug, PartialEq)]
pub struct WinApp {
    pub hwnd: HWND,
    /// Explicit AppUserModelID, if the window (or its process) set one.
    pub aumid: Option<String>,
    /// Full path of the program, lowercase.
    pub exe: String,
}

/// A top-level window the taskbar would show: visible, titled, not a tool window, not owned.
pub fn is_app_window(h: HWND) -> bool {
    unsafe {
        let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        let visible = IsWindowVisible(h).as_bool() && GetWindowTextLengthW(h) > 0;
        let tool = ex & WS_EX_TOOLWINDOW.0 != 0;
        let owned = GetWindow(h, GW_OWNER).is_ok_and(|o| !o.0.is_null());
        // Suspended Store apps keep an invisible-but-"visible" frame: DWM cloaks it.
        let mut cloaked = 0u32;
        let _ = windows::Win32::Graphics::Dwm::DwmGetWindowAttribute(h, windows::Win32::Graphics::Dwm::DWMWA_CLOAKED, &mut cloaked as *mut _ as _, 4);
        visible && !tool && !owned && listed_cloak(cloaked, OTHER_DESKTOPS.load(std::sync::atomic::Ordering::Relaxed))
    }
}

/// The dock also lists windows on other virtual desktops (DockCfg::show_other_desktops).
pub static OTHER_DESKTOPS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// DWM_CLOAKED_SHELL: the shell hid it, as it does a window on another virtual desktop.
const CLOAKED_SHELL: u32 = 2;

/// Whether a window cloaked as `cloaked` is listed: never while an app is suspended or DWM hid it
/// otherwise; on another desktop only when `other_desktops`.
fn listed_cloak(cloaked: u32, other_desktops: bool) -> bool {
    cloaked == 0 || (other_desktops && cloaked == CLOAKED_SHELL)
}

/// `h` is on another virtual desktop (the shell cloaked it).
pub fn on_other_desktop(h: HWND) -> bool {
    let mut cloaked = 0u32;
    unsafe {
        let _ = windows::Win32::Graphics::Dwm::DwmGetWindowAttribute(h, windows::Win32::Graphics::Dwm::DWMWA_CLOAKED, &mut cloaked as *mut _ as _, 4);
    }
    cloaked == CLOAKED_SHELL
}

#[cfg(test)]
#[test]
#[ignore = "reads this PC's Start menu"]
fn native_start_ids_of_desktop_apps_match_their_program() {
    crate::sys::com_mta();
    let Some(code) = crate::launcher::list().into_iter().find(|a| a.name == "Visual Studio Code") else { return };
    let k = match_key(&code.id);
    println!("{} -> {k}", code.id);
    assert!(k.ends_with("\\code.exe"), "{k}");
    let w = WinApp { hwnd: HWND::default(), exe: k.clone(), aumid: None };
    assert!(matches(&code.id, &w), "a VS Code window without an AUMID is VS Code's pinned tile");
}

/// A shell location rather than an app: `shell:RecycleBinFolder`, `shell:Downloads`, `::{CLSID}`.
/// Opened as itself; as an Apps-folder id it names nothing (the Recycle Bin didn't open).
pub fn is_shell_place(id: &str) -> bool {
    let l = id.to_ascii_lowercase();
    (l.starts_with("shell:") && !l.starts_with("shell:appsfolder")) || l.starts_with("::{")
}

#[cfg(test)]
#[test]
fn shell_places_open_as_themselves() {
    assert!(is_shell_place("shell:RecycleBinFolder"));
    assert!(is_shell_place("::{645FF040-5081-101B-9F08-00AA002F954E}"));
    assert!(!is_shell_place("shell:AppsFolder\\Brave"));
    assert!(!is_shell_place("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"));
}

/// File Explorer's AUMID (what Start and the taskbar know it by).
pub const EXPLORER: &str = "Microsoft.Windows.Explorer";

/// Shell surfaces that look like app windows but aren't apps.
pub fn is_shell(exe: &str) -> bool {
    ["\\explorer.exe", "\\piko.exe", "\\piko.exe", "\\textinputhost.exe", "\\shellexperiencehost.exe", "\\searchhost.exe", "\\startmenuexperiencehost.exe", "\\lockapp.exe"].iter().any(|s| exe.ends_with(s))
}

fn aumid(h: HWND) -> Option<String> {
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(h).ok()?;
        let pv = store.GetValue(&PKEY_APP_USER_MODEL_ID).ok()?;
        let p = PropVariantToStringAlloc(&pv).ok()?;
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as _));
        (!s.is_empty()).then_some(s)
    }
}

/// AUMID of a packaged process (Store apps, packaged desktop apps like Terminal); None otherwise.
pub fn process_aumid(pid: u32) -> Option<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 256];
        let mut n = buf.len() as u32;
        let ok = GetApplicationUserModelId(h, &mut n, Some(windows::core::PWSTR(buf.as_mut_ptr()))).is_ok();
        let _ = CloseHandle(h);
        (ok && n > 1).then(|| String::from_utf16_lossy(&buf[..n as usize - 1]))
    }
}

/// UWP apps draw inside an ApplicationFrameHost frame; the app itself is a child window's process.
fn hosted_pid(frame: HWND) -> Option<u32> {
    let mut own = 0u32;
    unsafe { GetWindowThreadProcessId(frame, Some(&mut own)) };
    let mut found = (own, 0u32);
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> windows::core::BOOL {
        let f = unsafe { &mut *(lp.0 as *mut (u32, u32)) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
        if pid != 0 && pid != f.0 {
            f.1 = pid;
            return windows::core::BOOL(0);
        }
        windows::core::BOOL(1)
    }
    unsafe {
        let _ = EnumChildWindows(Some(frame), Some(each), LPARAM(&mut found as *mut _ as isize));
    }
    (found.1 != 0).then_some(found.1)
}

pub fn window_app(h: HWND) -> Option<WinApp> {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    let mut exe = sys::pid_exe(pid)?.to_lowercase();
    if exe.ends_with("\\applicationframehost.exe") {
        if let Some(p) = hosted_pid(h) {
            pid = p;
            exe = sys::pid_exe(p).map(|e| e.to_lowercase()).unwrap_or(exe);
        }
    }
    // Explorer's folder windows carry no AUMID; the taskbar knows them as File Explorer, the id
    // a pinned File Explorer has, so they light up that tile instead of making their own.
    let aumid = aumid(h).or_else(|| process_aumid(pid)).or_else(|| exe.ends_with("\\explorer.exe").then(|| EXPLORER.to_string()));
    Some(WinApp { hwnd: h, aumid, exe })
}

/// Every app window, front to back (EnumWindows walks the z-order). A window's app never
/// changes, so identities are cached per HWND (`cache`, pruned to the windows still there);
/// a UWP frame is looked up again until its app's window is inside it.
pub fn app_windows(cache: &mut std::collections::HashMap<isize, (u32, WinApp)>) -> Vec<WinApp> {
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> windows::core::BOOL {
        let out = unsafe { &mut *(lp.0 as *mut Vec<HWND>) };
        if is_app_window(h) {
            out.push(h);
        }
        windows::core::BOOL(1)
    }
    let mut hs: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut hs as *mut _ as isize));
    }
    cache.retain(|k, _| hs.iter().any(|h| h.0 as isize == *k));
    let mut out = Vec::new();
    for h in hs {
        // Windows reuses window handles: an entry counts only for the same process.
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
        let a = match cache.get(&(h.0 as isize)) {
            Some((p, a)) if *p == pid => a.clone(),
            _ => {
                cache.remove(&(h.0 as isize));
                let Some(a) = window_app(h) else { continue };
                if !a.exe.ends_with("\\applicationframehost.exe") {
                    cache.insert(h.0 as isize, (pid, a.clone()));
                }
                a
            }
        };
        // Explorer's folder windows are an app here (unlike the shell's other surfaces).
        if !is_shell(&a.exe) || (a.exe.ends_with("\\explorer.exe") && unsafe { class(h) } == "CabinetWClass") {
            out.push(a);
        }
    }
    out
}

/// The key one app is known by: its AUMID, else its program.
pub fn identity(w: &WinApp) -> String {
    w.aumid.clone().unwrap_or_else(|| w.exe.clone())
}

unsafe fn class(h: HWND) -> String {
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// `{known-folder GUID}\rest` → real path (lowercase); anything else unchanged (lowercase).
pub fn expand(id: &str) -> String {
    expand_with(id, |g| unsafe {
        let p = SHGetKnownFolderPath(g, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        s
    })
}

fn expand_with(id: &str, folder: impl Fn(&GUID) -> Option<String>) -> String {
    if let Some(rest) = id.strip_prefix('{') {
        if let Some((g, tail)) = rest.split_once('}') {
            if let Some(base) = GUID::try_from(g).ok().and_then(|g| folder(&g)) {
                return format!("{}{}", base.trim_end_matches('\\'), tail).to_lowercase();
            }
        }
    }
    id.to_lowercase()
}

/// A folder an updater names after the version it holds: `app-1.0.9273` (Squirrel: Discord, Slack,
/// Figma…), `233.11799.241`.
fn is_version(part: &str) -> bool {
    let v = part.strip_prefix("app-").unwrap_or(part);
    v.contains('.') && v.split('.').all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// A program's path without the updater's version folder: the same before and after an update, and
/// the one its Start shortcut names (`…\Discord\Discord.exe` starts `…\Discord\app-1.0.9273\Discord.exe`).
fn steady(path: &str) -> std::borrow::Cow<'_, str> {
    if path.split('\\').any(is_version) {
        path.split('\\').filter(|p| !is_version(p)).collect::<Vec<_>>().join("\\").into()
    } else {
        path.into()
    }
}

/// Where a program is now: `path`, or when an update moved it, its newest version folder (else
/// the starter beside them).
pub fn current(path: &str) -> String {
    let p = std::path::Path::new(path);
    if !p.is_absolute() || p.exists() {
        return path.to_string();
    }
    let parts: Vec<&str> = path.split('\\').collect();
    let Some(at) = parts.iter().position(|p| is_version(p)) else { return path.to_string() };
    let (base, rest) = (parts[..at].join("\\"), parts[at + 1..].join("\\"));
    let version = |n: &str| -> Vec<u64> { n.trim_start_matches("app-").split('.').filter_map(|v| v.parse().ok()).collect() };
    let newest = std::fs::read_dir(&base).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| is_version(n) && std::path::Path::new(&format!("{base}\\{n}\\{rest}")).exists()).max_by_key(|n| version(n));
    match newest {
        Some(n) => format!("{base}\\{n}\\{rest}"),
        None => format!("{base}\\{rest}"),
    }
}

/// Does a pinned id (from the Apps folder, or an exe path dropped on the dock) name this window's app?
pub fn matches(id: &str, w: &WinApp) -> bool {
    matches_expanded(id, &match_key(id), w)
}

/// `matches` with `expand(id)` already worked out (the dock caches it).
pub fn matches_expanded(id: &str, expanded: &str, w: &WinApp) -> bool {
    w.aumid.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(id)) || steady(expanded) == steady(&w.exe)
}

/// What a pinned id is matched against a window's program by: a path id expanded; an Apps-folder
/// id of a desktop program, the program its Start shortcut runs (VS Code's windows don't carry
/// its Start id, `Microsoft.VisualStudioCode`, so they'd otherwise show as a second tile); else
/// the id itself. Lower case; looked up once per id.
pub fn match_key(id: &str) -> String {
    thread_local! {
        static KEYS: std::cell::RefCell<std::collections::HashMap<String, String>> = Default::default();
    }
    if let Some(k) = KEYS.with(|m| m.borrow().get(id).cloned()) {
        return k;
    }
    let ex = expand(id);
    let k = if std::path::Path::new(&ex).is_absolute() || id.contains('\\') {
        ex
    } else {
        start_target(id).map(|t| t.to_lowercase()).unwrap_or(ex)
    };
    KEYS.with(|m| m.borrow_mut().insert(id.to_string(), k.clone()));
    k
}

/// The program an Apps-folder entry's shortcut runs (desktop apps only).
fn start_target(id: &str) -> Option<String> {
    use windows::Win32::UI::Shell::PropertiesSystem::{SHGetPropertyStoreFromParsingName, GPS_DEFAULT};
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreFromParsingName(&HSTRING::from(crate::launcher::shell_path(id)), None, GPS_DEFAULT).ok()?;
        let pv = store.GetValue(&PKEY_LINK_TARGET_PARSING_PATH).ok()?;
        let p = PropVariantToStringAlloc(&pv).ok()?;
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as _));
        (s.to_lowercase().ends_with(".exe") && std::path::Path::new(&s).is_absolute()).then_some(s)
    }
}

/// What a shortcut (.lnk) starts: its AUMID if it carries one, else its target program.
pub fn link_app(lnk: &str) -> Option<String> {
    use windows::Win32::UI::Shell::PropertiesSystem::{SHGetPropertyStoreFromParsingName, GPS_DEFAULT};
    let read = |key: &PROPERTYKEY| -> Option<String> {
        unsafe {
            let store: IPropertyStore = SHGetPropertyStoreFromParsingName(&HSTRING::from(lnk), None, GPS_DEFAULT).ok()?;
            let pv = store.GetValue(key).ok()?;
            let p = PropVariantToStringAlloc(&pv).ok()?;
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as _));
            (!s.is_empty()).then_some(s)
        }
    };
    read(&PKEY_APP_USER_MODEL_ID).or_else(|| read(&PKEY_LINK_TARGET_PARSING_PATH))
}

/// The program behind a pinned id, if it is a desktop program: a path id expanded, else the
/// target of the Apps-folder shortcut (what Start launches). None for Store apps.
pub fn app_exe(id: &str) -> Option<String> {
    let ex = expand(id);
    if std::path::Path::new(&ex).is_absolute() {
        return Some(current(&ex));
    }
    link_app(&crate::launcher::shell_path(id)).filter(|t| t.to_lowercase().ends_with(".exe") && std::path::Path::new(t).is_absolute())
}

/// Open `files` with the app `id` (files dropped on its dock tile). Store apps go through the
/// activation manager; desktop programs get the paths as arguments. Runs on a worker thread.
pub fn open_with(id: String, files: Vec<String>) {
    std::thread::spawn(move || {
        sys::com_mta();
        if let Some(exe) = app_exe(&id) {
            let args = files.iter().map(|f| format!("\"{f}\"")).collect::<Vec<_>>().join(" ");
            unsafe {
                windows::Win32::UI::Shell::ShellExecuteW(None, windows::core::w!("open"), &HSTRING::from(exe), &HSTRING::from(args), PCWSTR::null(), SW_SHOWNORMAL);
            }
            return;
        }
        use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_LOCAL_SERVER};
        use windows::Win32::UI::Shell::*;
        unsafe {
            let Ok(mgr) = CoCreateInstance::<_, IApplicationActivationManager>(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER) else { return };
            for f in &files {
                let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(f.as_str()), None) else { continue };
                let Ok(arr) = SHCreateShellItemArrayFromShellItem::<_, IShellItemArray>(&item) else { continue };
                let _ = mgr.ActivateForFile(&HSTRING::from(id.as_str()), &arr, windows::core::w!("open"));
            }
        }
    });
}

/// Start a pinned item: Apps-folder ids through the shell, programs and files directly.
pub fn launch(id: &str) -> bool {
    if std::path::Path::new(id).is_absolute() || is_shell_place(id) {
        unsafe {
            let r = windows::Win32::UI::Shell::ShellExecuteW(None, windows::core::w!("open"), &HSTRING::from(current(id)), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
            r.0 as isize > 32
        }
    } else {
        crate::launcher::launch(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_desktops_are_listed_only_when_asked() {
        assert!(listed_cloak(0, false));
        assert!(!listed_cloak(CLOAKED_SHELL, false));
        assert!(listed_cloak(CLOAKED_SHELL, true));
        assert!(!listed_cloak(1, true), "an app's own cloak (suspended) never");
    }

    /// A handle Windows reused for another program's window is looked up again, not taken
    /// from the cache (a closed Explorer window's handle came back as a Brave window).
    #[test]
    fn a_reused_window_handle_is_not_the_old_app() {
        unsafe extern "system" fn def(h: HWND, m: u32, wp: windows::Win32::Foundation::WPARAM, lp: LPARAM) -> windows::Win32::Foundation::LRESULT {
            unsafe { DefWindowProcW(h, m, wp, lp) }
        }
        unsafe {
            let inst = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap();
            let wc = WNDCLASSW { lpfnWndProc: Some(def), hInstance: inst.into(), lpszClassName: windows::core::w!("PikoReuseTest"), ..Default::default() };
            RegisterClassW(&wc);
            let h = CreateWindowExW(Default::default(), windows::core::w!("PikoReuseTest"), windows::core::w!("reuse test"), WS_OVERLAPPEDWINDOW | WS_VISIBLE, -32000, -32000, 300, 200, None, None, Some(inst.into()), None).unwrap();
            let stale = WinApp { hwnd: h, aumid: Some(EXPLORER.into()), exe: r"c:\windows\explorer.exe".into() };
            let mut cache = std::collections::HashMap::from([(h.0 as isize, (u32::MAX, stale))]);
            let found = app_windows(&mut cache).into_iter().find(|w| w.hwnd == h);
            let _ = DestroyWindow(h);
            let me = std::env::current_exe().unwrap().to_string_lossy().to_lowercase();
            assert_eq!(found.expect("listed").exe, me, "looked up again");
            assert_eq!(cache[&(h.0 as isize)].0, std::process::id(), "cached for its real process");
        }
    }

    #[test]
    fn known_folder_ids_expand_to_paths() {
        let pf = GUID::from_u128(0x6D809377_6AF0_444B_8957_A3773F02200E);
        let f = |g: &GUID| (*g == pf).then(|| "C:\\Program Files".to_string());
        assert_eq!(expand_with("{6D809377-6AF0-444B-8957-A3773F02200E}\\Microsoft VS Code\\Code.exe", f), "c:\\program files\\microsoft vs code\\code.exe");
        assert_eq!(expand_with("Microsoft.WindowsTerminal_8wekyb3d8bbwe!App", f), "microsoft.windowsterminal_8wekyb3d8bbwe!app");
        assert_eq!(expand_with("{00000000-0000-0000-0000-000000000000}\\x.exe", f), "{00000000-0000-0000-0000-000000000000}\\x.exe");
    }

    /// Discord's update from 1.0.9272 to 1.0.9273 left its pinned tile without an icon, dead to a
    /// click, and a second Discord beside it.
    #[test]
    fn an_updated_app_is_still_the_same_app() {
        let running = WinApp { hwnd: HWND::default(), aumid: None, exe: r"c:\x\discord\app-1.0.9273\discord.exe".into() };
        assert!(matches(r"c:\x\discord\app-1.0.9272\discord.exe", &running), "pinned before the update");
        assert!(matches(r"C:\x\Discord\Discord.exe", &running), "Start's shortcut");
        assert!(!matches(r"c:\x\discord\app-1.0.9273\update.exe", &running));
        assert!(!matches(r"c:\x\slack\app-1.0.9273\discord.exe", &running));
        assert!(!is_version("app-data") && !is_version("7zip") && !is_version("discord.exe") && is_version("233.11799.241"));

        let dir = std::env::temp_dir().join(format!("piko-versions-{}", std::process::id()));
        for v in ["app-1.0.9", "app-1.0.10"] {
            std::fs::create_dir_all(dir.join(v)).unwrap();
            std::fs::write(dir.join(v).join("a.exe"), b"").unwrap();
        }
        let at = |v: &str| dir.join(v).join("a.exe").to_string_lossy().into_owned();
        assert_eq!(current(&at("app-1.0.8")), at("app-1.0.10"), "the newest, by number");
        assert_eq!(current(&at("app-1.0.9")), at("app-1.0.9"), "still there: itself");
        assert_eq!(current("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"), "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn aumid_or_path_matches() {
        let w = WinApp { hwnd: HWND::default(), aumid: Some("Chrome".into()), exe: "c:\\program files\\google\\chrome\\application\\chrome.exe".into() };
        assert!(matches("chrome", &w));
        assert!(matches("C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe", &w));
        assert!(!matches("MSEdge", &w));
    }

    /// Phase-0 spike: every app window's identity and which Apps-folder entry claims it.
    /// `cargo test identity_matrix -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn identity_matrix() {
        sys::com_mta();
        let apps = crate::launcher::list();
        for w in app_windows(&mut Default::default()) {
            let hit = apps.iter().find(|a| matches(&a.id, &w)).map(|a| format!("{} [{}]", a.name, a.id));
            println!("{:<28} aumid={:<52} -> {}", w.exe.rsplit('\\').next().unwrap_or(""), w.aumid.clone().unwrap_or("-".into()), hit.unwrap_or("NO MATCH".into()));
        }
    }
}
