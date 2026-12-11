//! Install, uninstall and updates. Piko installs itself for the current user (no administrator)
//! the first time it runs from a download: one folder under %LOCALAPPDATA%\Programs, a Start menu
//! shortcut and an entry in Settings → Apps to remove it. Updates come from the release feed; a
//! download is used only if its SHA-256 matches the one the feed published.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// The release feed: `{"version": "1.2.0", "url": "https://…/piko.exe", "sha256": "…", "notes": "…"}`.
/// Release builds point it at the repository they were built from (`PIKO_FEED`, set by CI).
pub const FEED: &str = match option_env!("PIKO_FEED") {
    Some(f) => f,
    None => "https://github.com/raphael0002/Piko/releases/latest/download/latest.json",
};
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const UNINSTALL: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Piko";
const UPDATE_FILE: &str = "piko-update.exe";
/// "Run without installing" was chosen: don't ask on every start (Settings → About can install).
const PREFS: &str = r"Software\Piko";

/// Where an install goes: one folder, one Start menu shortcut, one Settings → Apps entry.
pub struct Target {
    pub dir: PathBuf,
    pub link: PathBuf,
    pub key: String,
}

impl Target {
    pub fn user() -> Option<Self> {
        use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_Programs};
        Some(Self { dir: known(&FOLDERID_LocalAppData)?.join("Programs").join("Piko"), link: known(&FOLDERID_Programs)?.join("Piko.lnk"), key: UNINSTALL.into() })
    }
    pub fn exe(&self) -> PathBuf {
        self.dir.join("piko.exe")
    }
}

/// Runs before anything else. Handles `--uninstall` and `--apply-update`, keeps an install's
/// entry current, and offers to install when started from anywhere else (a download).
/// True: this process is done and should exit.
pub fn early() -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(t) = Target::user() else { return false };
    match args.first().map(String::as_str) {
        Some("--uninstall") => {
            uninstall_flow(&t);
            return true;
        }
        Some("--apply-update") => {
            apply_update(&args[1..]);
            return true;
        }
        Some("--send") | Some("--portable") => return false,
        _ => {}
    }
    let Ok(me) = std::env::current_exe() else { return false };
    if args.first().is_some_and(|a| a == "--install") {
        return setup_flow(&t, &me);
    }
    if same_path(&me, &t.exe()) {
        register(&t, &me);
        // Start with Windows follows the install if it was on.
        if crate::sys::autostart() {
            crate::sys::set_autostart_exe(Some(&me));
        }
        let _ = std::fs::remove_file(std::env::temp_dir().join(UPDATE_FILE));
        return false;
    }
    if is_dev(&me) || me.with_file_name("portable").exists() || reg_dword(PREFS, "Portable") == Some(1) {
        return false;
    }
    setup_flow(&t, &me)
}

/// Settings can offer to install: a downloaded copy, not a build from source, not installed.
pub fn can_install() -> bool {
    let (Ok(me), Some(t)) = (std::env::current_exe(), Target::user()) else { return false };
    !is_dev(&me) && !same_path(&me, &t.exe())
}

/// A build from the source tree (cargo's `target` folder) runs as it is.
fn is_dev(exe: &Path) -> bool {
    exe.components().any(|c| c.as_os_str().eq_ignore_ascii_case("target"))
}

fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()).to_string_lossy().to_lowercase();
    norm(a) == norm(b)
}

const ID_INSTALL: i32 = 100;
const ID_PORTABLE: i32 = 101;
const ID_REMOVE: i32 = 102;

fn setup_flow(t: &Target, me: &Path) -> bool {
    let installed = installed_version(t);
    let (head, body, check) = match &installed {
        Some(v) if newer(VERSION, v) => (format!("Update Piko to {VERSION}"), format!("Version {v} is installed. Your settings, dock and history stay as they are."), None),
        Some(_) => {
            // This version (or a newer one) is installed already: open that.
            launch(&t.exe(), &[]);
            return true;
        }
        None => (
            "Install Piko".to_string(),
            "A Dynamic Island, dock and menu bar for Windows.\n\nPiko installs for your account only, so no administrator is needed. You can remove it anytime from Settings → Apps.".to_string(),
            Some(("Start Piko when I sign in", true)),
        ),
    };
    let go = if installed.is_some() { "Update\nRestarts Piko with the new version" } else { "Install\nAdds Piko to the Start menu" };
    let buttons = [(ID_INSTALL, go), (ID_PORTABLE, "Run without installing\nNothing is added to this PC")];
    let Some((id, start)) = dialog(&head, &body, &buttons, check) else { return true };
    if id == ID_PORTABLE {
        reg_set(PREFS, "Portable", RegValue::Dword(1));
        return false;
    }
    if id != ID_INSTALL {
        return true;
    }
    close_running();
    match install(t, me, check.map(|_| start)) {
        Ok(()) => launch(&t.exe(), &[]),
        Err(e) => {
            dialog("Piko couldn't be installed", &format!("{e}\n\nClose any open Piko window and try again."), &[], None);
        }
    }
    true
}

/// Copies Piko into `t` and registers it. `autostart`: set or clear start-with-Windows (None: as it was).
pub fn install(t: &Target, from: &Path, autostart: Option<bool>) -> std::io::Result<()> {
    std::fs::create_dir_all(&t.dir)?;
    copy_retry(from, &t.exe())?;
    register(t, &t.exe());
    if let Some(on) = autostart {
        crate::sys::set_autostart_exe(on.then(|| t.exe()).as_deref());
    }
    Ok(())
}

/// The Settings → Apps entry and the Start menu shortcut, pointing at `exe`.
pub fn register(t: &Target, exe: &Path) {
    let exe_s = exe.display().to_string();
    for (name, v) in [
        ("DisplayName", "Piko"),
        ("DisplayVersion", VERSION),
        ("Publisher", "Piko"),
        ("DisplayIcon", &format!("{exe_s},0")),
        ("InstallLocation", &t.dir.display().to_string()),
        ("UninstallString", &format!("\"{exe_s}\" --uninstall")),
    ] {
        reg_set(&t.key, name, RegValue::Str(v));
    }
    let kb = std::fs::metadata(exe).map_or(0, |m| m.len() / 1024) as u32;
    reg_set(&t.key, "EstimatedSize", RegValue::Dword(kb));
    reg_set(&t.key, "NoModify", RegValue::Dword(1));
    reg_set(&t.key, "NoRepair", RegValue::Dword(1));
    let _ = make_link(&t.link, exe, "", "A Dynamic Island, dock and menu bar for Windows");
    // A new version may bring a new icon: Explorer, Start and the dock must stop showing the
    // cached one.
    crate::sys::refresh_shell_icon(exe);
    crate::sys::refresh_shell_icon(&t.link);
}

pub fn installed_version(t: &Target) -> Option<String> {
    t.exe().exists().then(|| reg_get(&t.key, "DisplayVersion")).flatten()
}

/// Everything `install` added, and with `wipe` the user's data too. The folder itself goes once
/// this process has exited (Windows keeps a running exe's file).
pub fn remove(t: &Target, wipe: bool) {
    let _ = std::fs::remove_file(&t.link);
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(t.key.as_str()));
    }
    crate::sys::set_autostart_exe(None);
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(PREFS));
    }
    if crate::sys::send_to_installed() {
        crate::sys::toggle_send_to();
    }
    if wipe {
        if let Some(d) = crate::store::data_dir() {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

fn uninstall_flow(t: &Target) {
    let body = "Piko, its Start menu shortcut and its start-with-Windows entry are removed. The Windows taskbar comes back if the dock had hidden it.";
    let Some((ID_REMOVE, wipe)) = dialog("Uninstall Piko?", body, &[(ID_REMOVE, "Uninstall")], Some(("Also delete my settings, dock and history", false))) else { return };
    close_running();
    remove(t, wipe);
    if std::env::current_exe().is_ok_and(|me| me.parent().is_some_and(|d| same_path(d, &t.dir))) {
        remove_dir_later(&t.dir);
    }
}

/// Deletes the install folder a moment after this process exits.
fn remove_dir_later(dir: &Path) {
    use std::os::windows::process::CommandExt;
    // Only ever the folder `install` made.
    if !dir.ends_with("Programs\\Piko") {
        return;
    }
    let _ = std::process::Command::new("cmd.exe")
        .raw_arg(format!("/d /c ping -n 3 127.0.0.1 >nul & rmdir /s /q \"{}\"", dir.display()))
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn();
}

/// Closes a running Piko and waits for it to finish (it restores the taskbar on the way out).
fn close_running() {
    unsafe {
        // This build's window, or one from before the rename.
        let Some(h) = FindWindowW(w!("PikoNotch"), None).ok().filter(|h| !h.is_invalid()).or_else(crate::sys::legacy_window) else { return };
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let p = OpenProcess(PROCESS_SYNCHRONIZE, false, pid);
        let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
        if let Ok(p) = p {
            WaitForSingleObject(p, 8000);
            let _ = CloseHandle(p);
        }
    }
}

/// `--apply-update <pid> <target>`: run from the downloaded file once the old Piko is closing.
fn apply_update(args: &[String]) {
    let (Some(pid), Some(target)) = (args.first().and_then(|p| p.parse::<u32>().ok()), args.get(1).map(PathBuf::from)) else { return };
    // Only ever Piko's own exe.
    if !target.file_name().is_some_and(|n| n.eq_ignore_ascii_case("piko.exe")) {
        return;
    }
    unsafe {
        if let Ok(p) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(p, 15_000);
            let _ = CloseHandle(p);
        }
    }
    let Ok(me) = std::env::current_exe() else { return };
    if let Err(e) = copy_retry(&me, &target) {
        dialog("Piko couldn't update", &format!("{e}\n\nThe version you had is still installed."), &[], None);
    }
    launch(&target, &[]);
}

/// Copies an exe, retrying while the old one is still closing.
fn copy_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    if same_path(from, to) {
        return Ok(());
    }
    let mut tries = 0;
    loop {
        match std::fs::copy(from, to) {
            Ok(_) => return Ok(()),
            Err(_) if tries < 40 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            Err(e) => return Err(e),
        }
    }
}

fn launch(exe: &Path, args: &[&str]) {
    let _ = std::process::Command::new(exe).args(args).spawn();
}

// ---------------- updates ----------------

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    pub url: String,
    pub sha256: String,
    /// Ed25519 signature of the exe (hex), made in CI with the release key's private half.
    pub sig: String,
    pub notes: String,
}

/// The release key's public half (Ed25519). The feed and the file come from the same place, so a
/// matching checksum alone proves nothing if that place is compromised: a download is only run
/// when its signature verifies against this key, whose private half never leaves CI's secrets.
const UPDATE_KEY: [u8; 32] = [
    0x74, 0x5b, 0x65, 0xee, 0x7c, 0x3c, 0x53, 0xed, 0x59, 0x48, 0x83, 0xa3, 0x32, 0x8d, 0xaa, 0x0b, 0xc0, 0xfa, 0x12, 0xae, 0x09, 0xdc, 0x70, 0x23, 0x71, 0x83, 0x38, 0x8d, 0xfa, 0xc3, 0x99,
    0x3d,
];

/// `sig` (128 hex digits, checked by `parse_feed`) is `key`'s Ed25519 signature of `bytes`.
fn signed_by(key: &[u8], bytes: &[u8], sig: &str) -> bool {
    let Some(sig) = (0..sig.len()).step_by(2).map(|i| sig.get(i..i + 2).and_then(|b| u8::from_str_radix(b, 16).ok())).collect::<Option<Vec<u8>>>() else { return false };
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key).verify(bytes, &sig).is_ok()
}

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Update {
    #[default]
    Idle,
    Checking,
    Current,
    Ready(Release),
    Downloading,
    Failed(String),
}

static STATE: Mutex<Update> = Mutex::new(Update::Idle);

pub fn state() -> Update {
    STATE.lock().map(|s| s.clone()).unwrap_or_default()
}

fn set(u: Update, hwnd: isize) {
    if let Ok(mut s) = STATE.lock() {
        *s = u;
    }
    unsafe {
        let _ = PostMessageW(Some(HWND(hwnd as _)), crate::sys::WM_APP_UPDATE, WPARAM(0), LPARAM(0));
    }
}

/// `a` is a later version than `b` ("1.10.0" > "1.9.2"; a leading "v" is fine).
pub fn newer(a: &str, b: &str) -> bool {
    let parts = |s: &str| -> Vec<u32> { s.trim().trim_start_matches(['v', 'V']).split(['.', '-', '+']).take(3).map(|p| p.parse().unwrap_or(0)).collect() };
    parts(a) > parts(b)
}

/// The feed's JSON, checked: an https download and a full SHA-256.
pub fn parse_feed(body: &str) -> Result<Release, String> {
    let v: serde_json::Value = serde_json::from_str(body).map_err(|_| "The update feed isn't readable.".to_string())?;
    let s = |k: &str| v[k].as_str().unwrap_or("").trim().to_string();
    let r = Release { version: s("version"), url: s("url"), sha256: s("sha256").to_ascii_lowercase(), sig: s("sig").to_ascii_lowercase(), notes: s("notes") };
    let hex = |h: &str, n: usize| h.len() == n && h.bytes().all(|b| b.is_ascii_hexdigit());
    if r.version.is_empty() || !r.url.starts_with("https://") || !hex(&r.sha256, 64) || !hex(&r.sig, 128) {
        return Err("The update feed is incomplete.".into());
    }
    Ok(r)
}

fn http() -> Option<windows::Web::Http::HttpClient> {
    let c = windows::Web::Http::HttpClient::new().ok()?;
    if let Ok(h) = c.DefaultRequestHeaders() {
        let _ = h.UserAgent().and_then(|ua| ua.TryParseAdd(&HSTRING::from(format!("Piko/{VERSION} (Windows)"))));
    }
    Some(c)
}

/// Asks the feed in the background; the answer arrives as `WM_APP_UPDATE` (see `state`).
pub fn check(hwnd: isize) {
    if matches!(state(), Update::Checking | Update::Downloading) {
        return;
    }
    set(Update::Checking, hwnd);
    std::thread::spawn(move || {
        let offline = || "Couldn't reach the update server. Check the connection and try again.".to_string();
        let body = (|| {
            let uri = windows::Foundation::Uri::CreateUri(&HSTRING::from(FEED)).map_err(|_| offline())?;
            let resp = http().ok_or_else(offline)?.GetAsync(&uri).and_then(|op| op.join()).map_err(|_| offline())?;
            match resp.StatusCode().map_err(|_| offline())?.0 {
                200..=299 => resp.Content().and_then(|c| c.ReadAsStringAsync()).and_then(|op| op.join()).map(|s| s.to_string()).map_err(|_| offline()),
                404 => Err("No update has been published yet. Try again later.".into()),
                code => Err(format!("The update server had a problem (error {code}). Try again later.")),
            }
        })();
        set(
            match body.and_then(|b| parse_feed(&b)) {
                Err(e) => Update::Failed(e),
                Ok(r) if newer(&r.version, VERSION) => Update::Ready(r),
                Ok(_) => Update::Current,
            },
            hwnd,
        );
    });
}

/// Downloads the ready update, checks it, and hands over to it: it replaces this exe once Piko
/// has closed, then starts the new version.
pub fn install_update(hwnd: isize) {
    let Update::Ready(r) = state() else { return };
    set(Update::Downloading, hwnd);
    std::thread::spawn(move || match download(&r) {
        Ok(file) => {
            let target = std::env::current_exe().unwrap_or_default();
            let started = std::process::Command::new(&file).arg("--apply-update").arg(std::process::id().to_string()).arg(&target).spawn();
            match started {
                Ok(_) => unsafe {
                    let _ = PostMessageW(Some(HWND(hwnd as _)), WM_CLOSE, WPARAM(0), LPARAM(0));
                },
                Err(e) => set(Update::Failed(format!("The update couldn't start ({e}).")), hwnd),
            }
        }
        Err(e) => set(Update::Failed(e), hwnd),
    });
}

fn download(r: &Release) -> Result<PathBuf, String> {
    let fail = || "The download didn't finish. Try again in a moment.".to_string();
    let uri = windows::Foundation::Uri::CreateUri(&HSTRING::from(r.url.as_str())).map_err(|_| fail())?;
    let buf = http().ok_or_else(fail)?.GetBufferAsync(&uri).map_err(|_| fail())?.join().map_err(|_| fail())?;
    let mut bytes = windows::core::Array::<u8>::new();
    windows::Security::Cryptography::CryptographicBuffer::CopyToByteArray(&buf, &mut bytes).map_err(|_| fail())?;
    if !hash_matches(&bytes, &r.sha256) {
        return Err("The download didn't match the published checksum, so it wasn't installed.".into());
    }
    if !signed_by(&UPDATE_KEY, &bytes, &r.sig) {
        return Err("The download isn't signed by Piko's release key, so it wasn't installed.".into());
    }
    let path = std::env::temp_dir().join(UPDATE_FILE);
    std::fs::write(&path, &bytes[..]).map_err(|e| e.to_string())?;
    Ok(path)
}

pub fn hash_matches(bytes: &[u8], sha256: &str) -> bool {
    let d = ring::digest::digest(&ring::digest::SHA256, bytes);
    let hex: String = d.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    !bytes.is_empty() && hex == sha256.to_ascii_lowercase()
}

/// What Settings shows for the update state, and the button's label.
pub fn status_text(u: &Update) -> (String, &'static str) {
    match u {
        Update::Idle => ("Not checked yet".into(), "Check now"),
        Update::Checking => ("Checking for updates…".into(), "Checking…"),
        Update::Current => (format!("Piko {VERSION} is up to date"), "Check now"),
        Update::Ready(r) => {
            let notes = r.notes.lines().next().unwrap_or("").trim();
            (if notes.is_empty() { format!("Version {} is ready to install", r.version) } else { format!("Version {} is ready to install: {notes}", r.version) }, "Install")
        }
        Update::Downloading => ("Downloading the update…".into(), "Downloading…"),
        Update::Failed(e) => (e.clone(), "Try again"),
    }
}

// ---------------- Windows helpers ----------------

fn known(id: &windows::core::GUID) -> Option<PathBuf> {
    use windows::Win32::UI::Shell::{SHGetKnownFolderPath, KNOWN_FOLDER_FLAG};
    unsafe {
        let p = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
        s.map(PathBuf::from)
    }
}

fn make_link(lnk: &Path, exe: &Path, args: &str, desc: &str) -> windows::core::Result<()> {
    use windows::core::Interface;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(exe.as_os_str()))?;
        link.SetArguments(&HSTRING::from(args))?;
        link.SetDescription(&HSTRING::from(desc))?;
        if let Some(d) = exe.parent() {
            link.SetWorkingDirectory(&HSTRING::from(d.as_os_str()))?;
        }
        if let Some(d) = lnk.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        link.cast::<IPersistFile>()?.Save(&HSTRING::from(lnk.as_os_str()), true)
    }
}

enum RegValue<'a> {
    Str(&'a str),
    Dword(u32),
}

fn reg_set(key: &str, name: &str, v: RegValue) {
    let (k, n) = (HSTRING::from(key), HSTRING::from(name));
    unsafe {
        let _ = match v {
            RegValue::Str(s) => {
                let d: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
                RegSetKeyValueW(HKEY_CURRENT_USER, &k, &n, REG_SZ.0, Some(d.as_ptr().cast()), (d.len() * 2) as u32)
            }
            RegValue::Dword(x) => RegSetKeyValueW(HKEY_CURRENT_USER, &k, &n, REG_DWORD.0, Some((&x as *const u32).cast()), 4),
        };
    }
}

pub(crate) fn reg_dword(key: &str, name: &str) -> Option<u32> {
    let (k, n) = (HSTRING::from(key), HSTRING::from(name));
    let (mut v, mut size) = (0u32, 4u32);
    unsafe { RegGetValueW(HKEY_CURRENT_USER, &k, &n, RRF_RT_REG_DWORD, None, Some((&mut v as *mut u32).cast()), Some(&mut size)) == ERROR_SUCCESS }.then_some(v)
}

fn reg_get(key: &str, name: &str) -> Option<String> {
    let (k, n) = (HSTRING::from(key), HSTRING::from(name));
    let mut buf = [0u16; 260];
    let mut size = (buf.len() * 2) as u32;
    unsafe {
        if RegGetValueW(HKEY_CURRENT_USER, &k, &n, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut size)) != ERROR_SUCCESS {
            return None;
        }
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(0);
    Some(String::from_utf16_lossy(&buf[..len]))
}

/// Asks in the setup window (Piko's own look), or in a task dialog where that can't start.
/// A button label's second line is the task dialog's note; the setup window shows the first.
fn dialog(head: &str, body: &str, buttons: &[(i32, &str)], check: Option<(&str, bool)>) -> Option<(i32, bool)> {
    let _ = unsafe { windows::Win32::System::Ole::OleInitialize(None) };
    let plain: Vec<(i32, &str, bool)> = buttons.iter().map(|(id, t)| (*id, t.split('\n').next().unwrap_or(t), *id == ID_REMOVE)).collect();
    if let Some((id, checked)) = crate::setupwin::ask(head, body, &plain, check) {
        // Cancel, Esc and the close box, like the task dialog's None.
        return (id != IDCANCEL.0 && !(id == IDOK.0 && buttons.is_empty())).then_some((id, checked));
    }
    task_dialog(head, body, buttons, check)
}

/// A native Windows dialog with the app's icon. `buttons` are command links ("Title\nNote"), a
/// Cancel button is always there; `check`: a checkbox and its start state.
/// Returns the button pressed (None: cancelled) and the checkbox.
fn task_dialog(head: &str, body: &str, buttons: &[(i32, &str)], check: Option<(&str, bool)>) -> Option<(i32, bool)> {
    let title = HSTRING::from("Piko");
    let (head, body) = (HSTRING::from(head), HSTRING::from(body));
    let texts: Vec<HSTRING> = buttons.iter().map(|(_, t)| HSTRING::from(*t)).collect();
    let btns: Vec<TASKDIALOG_BUTTON> = buttons.iter().zip(&texts).map(|((id, _), t)| TASKDIALOG_BUTTON { nButtonID: *id, pszButtonText: PCWSTR(t.as_ptr()) }).collect();
    let check_text = check.map(|(t, _)| HSTRING::from(t));
    let mut flags = TDF_ALLOW_DIALOG_CANCELLATION | TDF_POSITION_RELATIVE_TO_WINDOW;
    if !btns.is_empty() {
        flags |= TDF_USE_COMMAND_LINKS;
    }
    if check.is_some_and(|(_, on)| on) {
        flags |= TDF_VERIFICATION_FLAG_CHECKED;
    }
    let icon = crate::sys::app_icon();
    if icon.is_some() {
        flags |= TDF_USE_HICON_MAIN;
    }
    let cfg = TASKDIALOGCONFIG {
        cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as u32,
        dwFlags: flags,
        dwCommonButtons: if btns.is_empty() { TDCBF_OK_BUTTON } else { TDCBF_CANCEL_BUTTON },
        pszWindowTitle: PCWSTR(title.as_ptr()),
        Anonymous1: TASKDIALOGCONFIG_0 { hMainIcon: icon.unwrap_or_default() },
        pszMainInstruction: PCWSTR(head.as_ptr()),
        pszContent: PCWSTR(body.as_ptr()),
        cButtons: btns.len() as u32,
        pButtons: if btns.is_empty() { std::ptr::null() } else { btns.as_ptr() },
        nDefaultButton: buttons.first().map_or(0, |b| b.0),
        pszVerificationText: check_text.as_ref().map_or(PCWSTR::null(), |t| PCWSTR(t.as_ptr())),
        ..Default::default()
    };
    let (mut pressed, mut checked) = (0i32, windows::core::BOOL(0));
    unsafe { TaskDialogIndirect(&cfg, Some(&mut pressed), None, Some(&mut checked)) }.ok()?;
    (pressed != IDCANCEL.0 && pressed != IDOK.0 || buttons.is_empty()).then_some((pressed, checked.as_bool()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number() {
        assert!(newer("1.10.0", "1.9.2"));
        assert!(newer("v2.0.0", "1.99.99"));
        assert!(newer("1.0.1", "1.0"));
        assert!(!newer("1.0.0", "1.0.0"));
        assert!(!newer("0.9.0", "1.0.0"));
        assert!(!newer("1.0.0-beta", "1.0.0"), "a pre-release isn't newer than its release");
    }

    #[test]
    fn the_feed_must_name_an_https_file_and_its_hash() {
        let h = "a".repeat(64);
        let ok = format!(r#"{{"version":"1.2.0","url":"https://example.com/piko.exe","sha256":"{}","sig":"{}","notes":"Faster dock\nmore"}}"#, h.to_uppercase(), "c".repeat(128));
        assert!(parse_feed(&ok.replace(&"c".repeat(128), "abc")).is_err(), "a full signature");
        assert!(parse_feed(&ok.replace(",\"sig\":", ",\"x\":")).is_err(), "an unsigned feed is refused");
        let r = parse_feed(&ok).unwrap();
        assert_eq!((r.version.as_str(), r.sha256.as_str()), ("1.2.0", h.as_str()));
        assert!(parse_feed(&ok.replace("https://", "http://")).is_err(), "no plain http");
        assert!(parse_feed(&ok.replace(&h.to_uppercase(), "abc")).is_err(), "a full hash");
        assert!(parse_feed("<html>").is_err());
        let (text, button) = status_text(&Update::Ready(r));
        assert_eq!((text.as_str(), button), ("Version 1.2.0 is ready to install: Faster dock", "Install"));
    }

    /// A signature made the way CI makes it (`openssl pkeyutl -sign -rawin` with the release key)
    /// verifies against the embedded key; any change to the file or the signature fails.
    #[test]
    fn updates_must_carry_the_release_signature() {
        let msg = b"perch update signature check"; // signed with the release key before the rename
        let sig = "06cf562976f33a0f637708b39ea1c73bc24d9dbaabd3201ba3ce2af173e201bc1ac81a58ab162132f593d81884740f7dc018b111468825a779784b5e47143107";
        assert!(signed_by(&UPDATE_KEY, msg, sig));
        assert!(!signed_by(&UPDATE_KEY, b"perch update signature chek", sig), "a changed file");
        assert!(!signed_by(&UPDATE_KEY, msg, &sig.replace("06cf", "06ce")), "a changed signature");
        assert!(!signed_by(&UPDATE_KEY, msg, "zz"), "not hex");
    }

    #[test]
    fn downloads_are_checked_against_the_hash() {
        // SHA-256("abc")
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(hash_matches(b"abc", abc));
        assert!(hash_matches(b"abc", &abc.to_uppercase()));
        assert!(!hash_matches(b"abd", abc));
        assert!(!hash_matches(b"", abc));
    }

    #[test]
    fn dev_builds_and_downloads_are_told_apart() {
        assert!(is_dev(Path::new(r"D:\src\piko\target\release\piko.exe")));
        assert!(!is_dev(Path::new(r"C:\Users\me\Downloads\piko.exe")));
    }

    /// Install into a scratch folder and a scratch registry key, then remove it all again.
    #[test]
    fn install_registers_and_remove_cleans_up() {
        let root = std::env::temp_dir().join(format!("piko-setup-{}", std::process::id()));
        let t = Target { dir: root.join("Programs").join("Piko"), link: root.join("Start").join("Piko.lnk"), key: format!("Software\\PikoSetupTest{}", std::process::id()) };
        let src = root.join("piko-download.exe");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&src, b"MZ fake exe").unwrap();
        let before = crate::sys::autostart();
        install(&t, &src, None).unwrap();
        assert_eq!(std::fs::read(t.exe()).unwrap(), b"MZ fake exe");
        assert!(t.link.exists(), "a Start menu shortcut");
        assert_eq!(installed_version(&t).as_deref(), Some(VERSION));
        assert_eq!(reg_get(&t.key, "UninstallString"), Some(format!("\"{}\" --uninstall", t.exe().display())));
        assert_eq!(crate::sys::autostart(), before, "start with Windows untouched when not asked");
        // remove() also clears the real autostart entry: only clean up the scratch parts here.
        let _ = std::fs::remove_file(&t.link);
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(t.key.as_str()));
        }
        assert_eq!(installed_version(&t), None);
        let _ = std::fs::remove_dir_all(&root);
    }
}
