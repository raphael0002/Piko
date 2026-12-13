//! Hidden tray icons in the quick panel. Windows 11 keeps every notification-area icon's
//! program, tooltip, "shown on the taskbar" flag and a PNG snapshot under
//! HKCU\Control Panel\NotifyIconSettings; Piko lists the hidden ones whose program is running.
//! Clicks go to the real icon (UI Automation; right clicks via Explorer), and whatever popup
//! the app opens (classic menu or its own flyout) is moved just below the notch.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::core::{BOOL, BSTR, HSTRING};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::Win32::System::Variant::VARIANT;

/// Pixels an app's logo is loaded at: crisp at the panel's 24 px on a 250% display.
const LOGO_PX: i32 = 64;

/// One hidden tray icon.
pub struct TrayIcon {
    pub name: String,
    pub exe: String,
    pub img: Option<(u32, u32, Vec<u8>)>,
}

/// List hidden icons off the UI thread; posts `WM_APP_TRAY` (Box<Vec<TrayIcon>>).
pub fn scan() {
    std::thread::spawn(|| {
        crate::sys::com_mta();
        crate::sys::post(crate::sys::WM_APP_TRAY, hidden_icons());
    });
}

fn running_exes() -> HashMap<String, Vec<u32>> {
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    let mut out: HashMap<String, Vec<u32>> = HashMap::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                out.entry(String::from_utf16_lossy(&e.szExeFile[..n]).to_lowercase())
                    .or_default()
                    .push(e.th32ProcessID);
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// The processes running program `exe` (a path as the tray lists it).
pub fn pids(exe: &str) -> Vec<u32> {
    running_exes().remove(&exe_name(exe)).unwrap_or_default()
}

fn exe_name(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_lowercase()
}

/// This program's file name, lowercase (`piko.exe`).
fn own_exe() -> String {
    std::env::current_exe().map(|p| exe_name(&p.to_string_lossy())).unwrap_or_default()
}

pub fn hidden_icons() -> Vec<TrayIcon> {
    icons(false, 12)
}

/// Every running app's notification-area icon (shown on the taskbar or not), for the menu bar.
pub fn running_icons() -> Vec<TrayIcon> {
    icons(true, 16)
}

/// Programs that run other people's apps: their own icon and name say nothing about the app.
fn is_host(stem: &str) -> bool {
    let s = stem.trim_end_matches(".exe");
    ["python", "pythonw", "py", "pyw", "node", "java", "javaw", "electron", "wscript", "mshta", "dotnet", "autohotkey64", "autohotkey32", "powershell", "pwsh"].contains(&s)
}

/// Program `exe` ships an icon (for one that doesn't, the shell answers with a blank window).
fn has_icon(exe: &str) -> bool {
    unsafe { windows::Win32::UI::Shell::ExtractIconExW(&HSTRING::from(exe), -1, None, None, 0) > 0 }
}

/// Where tray program `exe` runs from now: updates leave its tray entry naming a folder that is
/// gone (a graphics driver's, a Store app's).
fn live_path(exe: &str, pids: &[u32]) -> String {
    let path = resolve(exe);
    if std::path::Path::new(&path).exists() {
        return path;
    }
    let stem = exe_name(exe);
    pids.iter().filter_map(|p| crate::sys::pid_exe(*p)).find(|p| exe_name(p) == stem).unwrap_or_else(|| crate::dock::apps::current(&path))
}

fn icons(promoted_too: bool, max: usize) -> Vec<TrayIcon> {
    let running = running_exes();
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<TrayIcon> = Vec::new();
    unsafe {
        let mut root = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, windows::core::w!("Control Panel\\NotifyIconSettings"), Some(0), KEY_READ, &mut root).is_err() {
            return out;
        }
        let mut i = 0u32;
        loop {
            let mut name = [0u16; 64];
            let mut len = name.len() as u32;
            if RegEnumKeyExW(root, i, Some(windows::core::PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None).is_err() {
                break;
            }
            i += 1;
            let sub = String::from_utf16_lossy(&name[..len as usize]);
            let path = HSTRING::from(sub.as_str());
            let read = |v: &str| -> Option<Vec<u8>> {
                let v = HSTRING::from(v);
                let mut size = 0u32;
                RegGetValueW(root, &path, &v, RRF_RT_ANY, None, None, Some(&mut size)).ok().ok()?;
                let mut buf = vec![0u8; size as usize];
                RegGetValueW(root, &path, &v, RRF_RT_ANY, None, Some(buf.as_mut_ptr() as _), Some(&mut size)).ok().ok()?;
                buf.truncate(size as usize);
                Some(buf)
            };
            let text = |b: Vec<u8>| {
                let w: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
                String::from_utf16_lossy(&w)
            };
            let promoted = read("IsPromoted").is_some_and(|b| b.first().copied().unwrap_or(0) != 0);
            let Some(exe) = read("ExecutablePath").map(text) else { continue };
            let stem = exe_name(&exe);
            let Some(pids) = running.get(&stem).filter(|_| stem != "explorer.exe") else { continue };
            // One entry per program (a program's other entries: older versions of it, its helpers),
            // but a host's are different apps.
            if (promoted && !promoted_too) || (!is_host(&stem) && !seen.insert(stem.clone())) {
                continue;
            }
            let exe = live_path(&exe, pids);
            // A Store app goes by its Start entry: its real name and logo (`WhatsApp.Root.exe` has neither).
            let store = exe.to_lowercase().contains("\\windowsapps\\").then(|| pids.iter().find_map(|p| crate::dock::apps::process_aumid(*p))).flatten();
            let tip = read("InitialTooltip").map(text).unwrap_or_default();
            let tip = tip.lines().next().unwrap_or("").trim().to_string();
            if is_host(&stem) && tip.is_empty() {
                continue; // which app it runs isn't known
            }
            // The app's own logo, sharp at any scale; Windows' snapshot of its tray icon (16-48 px,
            // taken once, sometimes a status glyph) only when the program has no icon of its own.
            // Piko's own: the brand icon (the shell may still cache an earlier build's).
            let snapshot = || read("IconSnapshot").and_then(|png| decode_png(&png, LOGO_PX as u32)).map(|(w, h, px)| crate::app::normalize_icon(w, h, &px));
            let logo = || crate::sys::app_logo(&store.as_ref().map_or_else(|| exe.clone(), |id| crate::launcher::shell_path(id)), LOGO_PX);
            let img = if stem == own_exe() {
                decode_png(crate::share::APP_ICON_PNG, LOGO_PX as u32)
            } else if is_host(&stem) || (store.is_none() && !has_icon(&exe)) {
                snapshot().or_else(logo)
            } else {
                logo().or_else(snapshot)
            };
            let fallback = || store.as_ref().and_then(|id| crate::launcher::name_of(id)).or_else(|| crate::sys::file_description(&exe)).unwrap_or_else(|| stem.trim_end_matches(".exe").to_string());
            let name = if tip.is_empty() { fallback() } else { tip };
            if out.iter().any(|t| t.name == name) {
                continue; // one program's helpers often share its tooltip
            }
            out.push(TrayIcon { name, exe, img });
        }
        let _ = RegCloseKey(root);
    }
    out.truncate(max);
    out
}

fn decode_png(bytes: &[u8], max: u32) -> Option<(u32, u32, Vec<u8>)> {
    let stream = unsafe { windows::Win32::UI::Shell::SHCreateMemStream(Some(bytes))? };
    crate::sys::decode_stream(&stream, max)
}

static MENU_ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn menu_active() -> bool {
    MENU_ACTIVE.load(Ordering::Acquire)
}

/// Click a hidden icon (left: the app's own action, right: its menu). Whatever popup the app
/// opens (a classic menu or its own flyout) is moved to `anchor`, just below the notch, and the
/// notch stays open until it closes. If the app opened a window instead, the notch closes.
pub fn activate(name: String, exe: String, anchor: POINT, right: bool) {
    if MENU_ACTIVE.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(move || {
        crate::sys::com_mta();
        let mut collapse = !right;
        match uia_click(&name, &exe, anchor, right) {
            Some(ClickResult::Menu { hwnd, placement: Ok(()) }) => {
                collapse = false;
                // Keep the notch expanded (and below the menu) while the app's menu is open.
                while unsafe { IsWindowVisible(hwnd).as_bool() } {
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            // The icon isn't in the tray any more: open the program instead of doing nothing.
            None => crate::sys::open_path(&resolve(&exe)),
            _ => {}
        }
        MENU_ACTIVE.store(false, Ordering::Release);
        crate::sys::post_raw(crate::sys::WM_APP_TRAY_MENU_END, collapse as usize, 0);
    });
}

/// `{KnownFolderGuid}\rest` → a real path.
pub fn resolve(path: &str) -> String {
    if let (Some(rest), true) = (path.strip_prefix('{').and_then(|p| p.split_once('}')), path.starts_with('{')) {
        if let Ok(g) = windows::core::GUID::try_from(rest.0) {
            if let Ok(p) = unsafe { windows::Win32::UI::Shell::SHGetKnownFolderPath(&g, windows::Win32::UI::Shell::KNOWN_FOLDER_FLAG(0), None) } {
                let base = unsafe { p.to_string().unwrap_or_default() };
                unsafe { CoTaskMemFree(Some(p.0 as _)) };
                return format!("{base}{}", rest.1);
            }
        }
    }
    path.to_string()
}

/// The "Show hidden icons" chevron, by its name only (other taskbar buttons such as Show
/// Desktop share its automation id).
fn is_chevron(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("hidden icon") || n.contains("show hidden")
}

/// The taskbar's XAML content (Windows 11 hosts it in a DesktopWindowContentBridge child).
fn taskbar_root(ua: &IUIAutomation) -> Option<IUIAutomationElement> {
    unsafe {
        let taskbar = FindWindowW(windows::core::w!("Shell_TrayWnd"), None).ok()?;
        let bridge = FindWindowExW(Some(taskbar), None, windows::core::w!("Windows.UI.Composition.DesktopWindowContentBridge"), None).ok();
        ua.ElementFromHandle(bridge.unwrap_or(taskbar)).ok()
    }
}

enum ClickResult {
    Menu { hwnd: HWND, placement: windows::core::Result<()> },
    Unobserved,
}

fn uia_click(name: &str, exe: &str, anchor: POINT, right: bool) -> Option<ClickResult> {
    unsafe {
        let ua: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()?;
        let bar = taskbar_root(&ua)?;
        let buttons = bar.FindAll(TreeScope_Descendants, &ua.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_ButtonControlTypeId.0)).ok()?).ok()?;
        // Find the icon by its tooltip (or program name): on the taskbar first (no flyout, fast),
        // else in the hidden-icons flyout.
        let want = name.trim().to_lowercase();
        let stem = exe_name(exe).trim_end_matches(".exe").to_string();
        let pick = |list: &IUIAutomationElementArray| -> Option<IUIAutomationElement> {
            for k in 0..list.Length().ok()? {
                let b = list.GetElement(k).ok()?;
                let nm = b.CurrentName().unwrap_or(BSTR::new()).to_string().trim().to_lowercase();
                if nm.is_empty() || is_chevron(&nm) || nm.contains("show desktop") {
                    continue;
                }
                if nm.contains(&want) || want.contains(&nm) || nm.contains(&stem) {
                    return Some(b);
                }
            }
            None
        };
        let flyout = || FindWindowW(windows::core::w!("TopLevelWindowForOverflowXamlIsland"), None).ok().filter(|h| IsWindowVisible(*h).as_bool());
        let direct = pick(&buttons);
        let opened_flyout = direct.is_none() && flyout().is_none();
        if opened_flyout {
            // Open Windows' hidden-icons flyout with the taskbar's chevron.
            let mut chevron = None;
            for k in 0..buttons.Length().ok()? {
                let b = buttons.GetElement(k).ok()?;
                if is_chevron(&b.CurrentName().unwrap_or_default().to_string()) {
                    chevron = Some(b);
                    break;
                }
            }
            chevron?.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId).ok()?.Invoke().ok()?;
        }
        let mut fly = None;
        if direct.is_none() {
            // Poll briefly: the flyout usually appears within one or two compositor frames.
            for _ in 0..70 {
                if let Some(h) = flyout() {
                    fly = Some(h);
                    break;
                }
                std::thread::sleep(Duration::from_millis(12));
            }
        }
        let cond = ua.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_ButtonControlTypeId.0)).ok()?;
        let target = direct.or_else(|| {
            fly.and_then(|h| ua.ElementFromHandle(h).ok())
                .and_then(|f| f.FindAll(TreeScope_Descendants, &cond).ok())
                .and_then(|l| pick(&l))
        });
        let close_flyout = || {
            if let Some(h) = fly.filter(|_| opened_flyout) {
                let _ = ShowWindowAsync(h, SW_HIDE);
            }
        };
        let Some(target) = target else {
            close_flyout();
            return None;
        };
        // A tray helper can ask a different process to open its menu. Prefer the registered
        // process; a classic menu must open at the icon, the app's own popup can be anywhere.
        let pids = running_exes().remove(&exe_name(exe)).unwrap_or_default();
        let r = target.CurrentBoundingRectangle().ok()?;
        let source = POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 };
        let before = native_menus(&pids);
        if !right {
            target.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId).ok()?.Invoke().ok()?;
        } else {
            let mut back = POINT::default();
            GetCursorPos(&mut back).ok()?;
            SetCursorPos(source.x, source.y).ok()?;
            let click = |flag: MOUSE_EVENT_FLAGS| INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dwFlags: flag, ..Default::default() } } };
            let size = std::mem::size_of::<INPUT>() as i32;
            let sent = SendInput(&[click(MOUSEEVENTF_RIGHTDOWN), click(MOUSEEVENTF_RIGHTUP)], size);
            if sent == 1 {
                SendInput(&[click(MOUSEEVENTF_RIGHTUP)], size);
            }
            std::thread::sleep(Duration::from_millis(30));
            let mut current = POINT::default();
            if GetCursorPos(&mut current).is_ok() && current == source {
                let _ = SetCursorPos(back.x, back.y);
            }
            if sent != 2 {
                close_flyout();
                return None;
            }
        }
        {
            let deadline = Instant::now() + Duration::from_millis(650);
            while Instant::now() < deadline {
                let menus = native_menus(&pids);
                let mut candidates = menus.iter().filter(|m| {
                    !before.iter().any(|old| old.hwnd == m.hwnd) && (m.near(source) || !m.classic)
                });
                let first = candidates.next();
                let menu = first.filter(|m| pids.contains(&m.pid))
                    .or_else(|| candidates.clone().find(|m| pids.contains(&m.pid)))
                    .or_else(|| first.filter(|_| candidates.next().is_none()));
                if let Some(menu) = menu {
                    let placement = place_menu(menu.hwnd, anchor);
                    if placement.is_ok() {
                        close_flyout();
                    }
                    return Some(ClickResult::Menu { hwnd: menu.hwnd, placement });
                }
                std::thread::sleep(Duration::from_millis(8));
            }
            #[cfg(test)]
            println!("tray menu lookup at {source:?}, expected PID(s) {pids:?}, before {before:?}, after {:?}", native_menus(&pids));
            close_flyout();
            // No popup: the app opened a window (or showed nothing we can move).
            Some(ClickResult::Unobserved)
        }
    }
}

#[derive(Debug)]
struct NativeMenu {
    hwnd: HWND,
    pid: u32,
    rect: RECT,
    /// A classic Win32 menu (`#32768`); else the app's own popup window.
    classic: bool,
}

impl NativeMenu {
    fn near(&self, p: POINT) -> bool {
        // A popup can open above or to the left of the click.
        let r = self.rect;
        p.x >= r.left - 32 && p.x <= r.right + 32
            && p.y >= r.top - 32 && p.y <= r.bottom + 32
    }
}

/// Visible popups: every classic menu, plus menu-sized captionless popup windows of `pids`
/// (Qt, Chromium, XAML and other custom tray menus and flyouts).
fn native_menus(pids: &[u32]) -> Vec<NativeMenu> {
    unsafe extern "system" fn collect(hwnd: HWND, lp: LPARAM) -> BOOL {
        let (menus, pids) = &mut *(lp.0 as *mut (Vec<NativeMenu>, &[u32]));
        if IsWindowVisible(hwnd).as_bool() {
            let mut class = [0u16; 32];
            let n = GetClassNameW(hwnd, &mut class).max(0) as usize;
            let classic = class[..n].iter().copied().eq("#32768".encode_utf16());
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let mut rect = RECT::default();
            if (classic || pids.contains(&pid)) && GetWindowRect(hwnd, &mut rect).is_ok() {
                let style = WINDOW_STYLE(GetWindowLongW(hwnd, GWL_STYLE) as u32);
                let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
                let popup = style.contains(WS_POPUP) && !style.contains(WS_CAPTION) && (40..=900).contains(&w) && (20..=1400).contains(&h);
                if classic || popup {
                    menus.push(NativeMenu { hwnd, pid, rect, classic });
                }
            }
        }
        BOOL(1)
    }
    let mut state: (Vec<NativeMenu>, &[u32]) = (Vec::new(), pids);
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut state as *mut _ as isize));
    }
    state.0
}

fn popup_origin(anchor: POINT, size: (i32, i32), work: RECT) -> POINT {
    let (width, height) = size;
    let y = if anchor.y + height <= work.bottom { anchor.y } else { anchor.y - height };
    POINT {
        x: anchor.x.clamp(work.left, (work.right - width).max(work.left)),
        y: y.clamp(work.top, (work.bottom - height).max(work.top)),
    }
}

fn place_menu(menu: HWND, anchor: POINT) -> windows::core::Result<()> {
    unsafe {
        let mut rect = RECT::default();
        GetWindowRect(menu, &mut rect)?;
        let mut monitor = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(MonitorFromPoint(anchor, MONITOR_DEFAULTTONEAREST), &mut monitor).ok()?;
        let at = popup_origin(anchor, (rect.right - rect.left, rect.bottom - rect.top), monitor.rcWork);
        let result = SetWindowPos(menu, Some(HWND_TOPMOST), at.x, at.y, 0, 0, SWP_NOSIZE | SWP_NOOWNERZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
        #[cfg(test)]
        println!("place tray menu at {at:?}: {result:?}");
        result
    }
}

/// For the dry-run test: open the flyout, list the icon names Piko would match, close it.
#[cfg(test)]
fn flyout_names() -> Option<(String, Vec<String>)> {
    unsafe {
        let ua: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()?;
        let bar = taskbar_root(&ua)?;
        let cond = ua.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_ButtonControlTypeId.0)).ok()?;
        let buttons = bar.FindAll(TreeScope_Descendants, &cond).ok()?;
        let mut chevron = None;
        let mut seen = Vec::new();
        for k in 0..buttons.Length().ok()? {
            let b = buttons.GetElement(k).ok()?;
            let id = b.CurrentAutomationId().unwrap_or_default().to_string();
            let nm = b.CurrentName().unwrap_or_default().to_string();
            seen.push(format!("{nm} [{id}]"));
            if is_chevron(&nm) {
                chevron = Some((b, format!("{nm} [{id}]")));
            }
        }
        let Some((chev, label)) = chevron else { return Some(("NOT FOUND among: ".to_string() + &seen.join(" ; "), vec![])) };
        let inv = chev.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId).ok()?;
        inv.Invoke().ok()?;
        std::thread::sleep(std::time::Duration::from_millis(600));
        let mut names = Vec::new();
        if let Ok(h) = FindWindowW(windows::core::w!("TopLevelWindowForOverflowXamlIsland"), None) {
            let fly = ua.ElementFromHandle(h).ok()?;
            let icons = fly.FindAll(TreeScope_Descendants, &cond).ok()?;
            for k in 0..icons.Length().ok()? {
                names.push(icons.GetElement(k).ok()?.CurrentName().unwrap_or_default().to_string());
            }
        }
        let _ = inv.Invoke(); // close it again
        Some((label, names))
    }
}

#[cfg(test)]
mod tests {
    /// Opens and closes Windows' hidden-icons flyout (no icon is clicked):
    /// `cargo test --release -- --ignored tray_dry_run --nocapture`
    #[test]
    #[ignore]
    fn tray_dry_run() {
        crate::sys::com_mta();
        let (chevron, names) = super::flyout_names().expect("UI Automation");
        println!("chevron: {chevron}\nflyout icons: {names:?}");
        assert!(!names.is_empty(), "the flyout lists icons");
    }

    /// Live, with the user's OK: right-click a real hidden icon, report the menu it opened,
    /// close that menu. `cargo test --release -- --ignored tray_right_click_live --nocapture`
    #[test]
    #[ignore]
    fn tray_right_click_live() {
        use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
        unsafe { let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); }
        crate::sys::com_mta();
        let icons = super::hidden_icons();
        let want = std::env::var("TRAY_ICON").unwrap_or_else(|_| "nvidia".into());
        let t = icons.iter().find(|i| i.name.to_lowercase().contains(&want)).expect("icon");
        println!("right-clicking {:?} ({})", t.name, t.exe);
        unsafe {
            use super::*;
            let mut cursor = POINT::default();
            GetCursorPos(&mut cursor).expect("cursor");
            let mut monitor = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            assert!(GetMonitorInfoW(MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST), &mut monitor).as_bool());
            let work = monitor.rcWork;
            let anchor = POINT { x: (work.left + work.right) / 2, y: work.top + 120 };
            let Some(ClickResult::Menu { hwnd: menu, placement }) = super::uia_click(&t.name, &t.exe, anchor, true) else {
                panic!("native popup");
            };
            std::thread::sleep(Duration::from_millis(220));
            let mut rect = RECT::default();
            let positioned = GetWindowRect(menu, &mut rect).is_ok() && IsWindowVisible(menu).as_bool();
            let thread = GetWindowThreadProcessId(menu, None);
            let mut info = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
            if GetGUIThreadInfo(thread, &mut info).is_ok() && !info.hwndMenuOwner.is_invalid() {
                let _ = PostMessageW(Some(info.hwndMenuOwner), WM_CANCELMODE, WPARAM(0), LPARAM(0));
            }
            assert!(positioned, "native menu stayed available");
            match placement {
                Ok(()) => assert_eq!(
                    POINT { x: rect.left, y: rect.top },
                    popup_origin(anchor, (rect.right - rect.left, rect.bottom - rect.top), work)
                ),
                Err(e) => {
                    assert_eq!(e.code(), E_ACCESSDENIED, "{e}");
                    println!("Windows kept the protected menu at its original location");
                }
            }
        }
    }

    #[test]
    fn native_menu_flips_and_clamps_on_the_selected_monitor() {
        use super::*;
        let work = RECT { left: -1440, top: 0, right: 0, bottom: 900 };
        let size = (250, 180);
        assert_eq!(popup_origin(POINT { x: -900, y: 120 }, size, work), POINT { x: -900, y: 120 });
        assert_eq!(popup_origin(POINT { x: -50, y: 860 }, size, work), POINT { x: -250, y: 680 });
    }

    /// What the menu bar's panel lists, as `tray.png` in `PIKO_SHOTS` (48 px icons, the size on a
    /// 200 % display).
    #[test]
    #[ignore = "reads this PC's tray"]
    fn native_tray_icons_sheet() {
        crate::sys::com_mta();
        let list = super::running_icons();
        let (cell, n) = (64usize, list.len());
        let mut sheet = [56u8, 52, 40, 255].repeat(cell * cell * n);
        for (i, t) in list.iter().enumerate() {
            println!("{:<28} {:?} {}", t.name, t.img.as_ref().map(|i| (i.0, i.1)), t.exe);
            let Some((w, h, px)) = &t.img else { continue };
            for y in 0..*h as usize {
                for x in 0..*w as usize {
                    let (s, d) = ((y * *w as usize + x) * 4, (y * cell * n + i * cell + x) * 4);
                    for c in 0..3 {
                        sheet[d + c] = (px[s + c] as u32 + sheet[d + c] as u32 * (255 - px[s + 3] as u32) / 255).min(255) as u8;
                    }
                }
            }
        }
        if let Some(dir) = std::env::var_os("PIKO_SHOTS") {
            std::fs::write(std::path::PathBuf::from(dir).join("tray.png"), crate::sys::png_bytes((cell * n) as u32, cell as u32, &sheet).unwrap()).unwrap();
        }
    }

    #[test]
    fn a_moved_program_is_found_where_it_runs() {
        let me = std::env::current_exe().unwrap().to_string_lossy().into_owned();
        let stale = format!(r"C:\no\such\driver\{}", super::exe_name(&me));
        assert_eq!(super::live_path(&stale, &[std::process::id()]).to_lowercase(), me.to_lowercase());
        assert_eq!(super::live_path(&me, &[]), me);
        let windows = std::env::var("SystemRoot").unwrap_or("C:\\Windows".into());
        assert!(super::has_icon(&format!("{windows}\\explorer.exe")) && !super::has_icon(&format!("{windows}\\System32\\where.exe")));
        assert!(super::is_host("python.exe") && !super::is_host("docker desktop.exe"));
    }

    #[test]
    fn known_folder_paths_resolve() {
        crate::sys::com_mta();
        // FOLDERID_ProgramFilesX64 {6D809377-6AF0-444b-8957-A3773F02200E}
        let p = super::resolve("{6D809377-6AF0-444b-8957-A3773F02200E}\\App\\app.exe");
        assert!(p.ends_with("\\App\\app.exe") && !p.starts_with('{'), "{p}");
        assert_eq!(super::exe_name("C:\\X\\Foo.EXE"), "foo.exe");
        let _ = super::hidden_icons(); // reads only
    }
}
