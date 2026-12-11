//! iPhone (and any SMB client) file sharing with no app: a Windows network share the
//! iPhone's Files app connects to (Browse → ⋯ → Connect to Server → smb://this-PC).
//!
//! `%USERPROFILE%\Piko Share` holds Inbox (iPhone → PC; new files land on the shelf) and
//! Outbox (PC → iPhone). Setup needs administrator rights once (one UAC prompt):
//! - a local account `PikoShare` with a random password, in no group (so it can't sign in
//!   at the console, only reach this share), hidden from the sign-in screen;
//! - the share `Piko` for that account only, with SMB encryption required;
//! - Windows' File and Printer Sharing firewall rules on Private networks only.
//!
//! Remove undoes the account, the share and the sign-in-screen entry (files stay).

use std::path::PathBuf;

pub const USER: &str = "PikoShare";
pub const SHARE: &str = "Piko";

#[cfg(not(test))]
pub fn root() -> PathBuf {
    PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join("Piko Share")
}

#[cfg(test)]
pub fn root() -> PathBuf {
    std::env::temp_dir().join("piko-smb-test")
}

pub fn inbox() -> PathBuf {
    root().join("Inbox")
}

pub fn outbox() -> PathBuf {
    root().join("Outbox")
}

/// A strong password an iPhone can still type: 20 letters and digits (no look-alikes).
pub fn new_password() -> String {
    const SET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    let mut b = [0u8; 20];
    let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b);
    b.iter().map(|x| SET.get(*x as usize % SET.len()).copied().unwrap_or(b'x') as char).collect()
}

/// PowerShell single-quoted literal.
fn lit(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Removes the share and account from before the app was renamed (same feature, old names).
fn legacy_cleanup() -> String {
    crate::LEGACY_NAMES
        .iter()
        .map(|name| {
            let user = format!("{name}Share");
            format!(
        r#"if (Get-SmbShare -Name {share} -ErrorAction SilentlyContinue) {{ Remove-SmbShare -Name {share} -Force }}
if (Get-LocalUser -Name {user} -ErrorAction SilentlyContinue) {{ Remove-LocalUser -Name {user} }}
Remove-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon\SpecialAccounts\UserList' -Name {user} -ErrorAction SilentlyContinue"#,
                share = lit(name),
                user = lit(&user),
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The share folder from before a rename (`Perch Share`, `Islet Share`), if one is still there.
fn legacy_dir() -> Option<PathBuf> {
    let r = root();
    crate::LEGACY_NAMES.iter().map(|n| r.with_file_name(format!("{n} Share"))).find(|p| p.is_dir())
}

/// Set up under the old name and not yet moved: the iPhone would be told a name that doesn't
/// exist, so the setup must run once more (it moves the old folder and removes the old share).
pub fn legacy_setup() -> bool {
    let r = root();
    !r.exists() && legacy_dir().is_some()
}

fn setup_script(password: &str, root: &str) -> String {
    format!(
        r#"$ErrorActionPreference = 'Stop'
{legacy}
$root = {root}
# Files from before the rename move with the folder (same Inbox and Outbox).
foreach ($name in @({legacy_dirs})) {{
  $old = Join-Path (Split-Path $root) $name
  if ((Test-Path $old) -and -not (Test-Path $root)) {{ Rename-Item -Path $old -NewName (Split-Path $root -Leaf) }}
}}
$pw = ConvertTo-SecureString {pw} -AsPlainText -Force
if (Get-LocalUser -Name {user} -ErrorAction SilentlyContinue) {{
  Set-LocalUser -Name {user} -Password $pw -PasswordNeverExpires $true
}} else {{
  New-LocalUser -Name {user} -Password $pw -PasswordNeverExpires -UserMayNotChangePassword -AccountNeverExpires -Description 'Piko: iPhone file sharing (network only)' | Out-Null
}}
$k = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon\SpecialAccounts\UserList'
New-Item -Path $k -Force | Out-Null
New-ItemProperty -Path $k -Name {user} -Value 0 -PropertyType DWord -Force | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $root 'Inbox'), (Join-Path $root 'Outbox') | Out-Null
icacls $root /grant "$env:COMPUTERNAME\{plain_user}:(OI)(CI)M" | Out-Null
if (Get-SmbShare -Name {share} -ErrorAction SilentlyContinue) {{ Remove-SmbShare -Name {share} -Force }}
New-SmbShare -Name {share} -Path $root -FullAccess "$env:COMPUTERNAME\{plain_user}" -EncryptData $true -Description 'Piko: iPhone inbox and outbox' | Out-Null
Set-Service -Name LanmanServer -StartupType Automatic
Start-Service -Name LanmanServer
Get-NetFirewallRule -Group '@FirewallAPI.dll,-28502' | Where-Object {{ $_.Profile -match 'Private' -and $_.Profile -notmatch 'Public' }} | Enable-NetFirewallRule
"#,
        legacy = legacy_cleanup(),
        legacy_dirs = crate::LEGACY_NAMES.iter().map(|n| lit(&format!("{n} Share"))).collect::<Vec<_>>().join(", "),
        pw = lit(password),
        user = lit(USER),
        plain_user = USER,
        share = lit(SHARE),
        root = lit(root),
    )
}

fn remove_script(root: &str) -> String {
    format!(
        r#"$ErrorActionPreference = 'Continue'
{legacy}
if (Get-SmbShare -Name {share} -ErrorAction SilentlyContinue) {{ Remove-SmbShare -Name {share} -Force }}
if (Get-LocalUser -Name {user} -ErrorAction SilentlyContinue) {{ Remove-LocalUser -Name {user} }}
Remove-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon\SpecialAccounts\UserList' -Name {user} -ErrorAction SilentlyContinue
icacls {root} /remove "$env:COMPUTERNAME\{plain_user}" | Out-Null
exit 0
"#,
        legacy = legacy_cleanup(),
        share = lit(SHARE),
        user = lit(USER),
        plain_user = USER,
        root = lit(root),
    )
}

/// Run a script elevated (one UAC prompt) and wait. Blocks: call from a worker thread.
fn run_elevated(script: &str) -> Result<(), String> {
    use windows::core::{w, HSTRING};
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    // -EncodedCommand: UTF-16LE base64, so no quoting can break the script.
    let utf16: Vec<u8> = script.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
    let args = HSTRING::from(format!("-NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand {}", base64(&utf16)));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: w!("powershell.exe"),
        lpParameters: windows::core::PCWSTR(args.as_ptr()),
        nShow: windows::Win32::UI::WindowsAndMessaging::SW_HIDE.0,
        ..Default::default()
    };
    unsafe {
        ShellExecuteExW(&mut info).map_err(|_| "Windows didn't allow it (the administrator prompt was declined)".to_string())?;
        if info.hProcess.is_invalid() {
            return Err("Couldn't start the setup".into());
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1u32;
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        if code == 0 {
            Ok(())
        } else {
            Err(format!("Setup failed (code {code})"))
        }
    }
}

fn base64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = c.iter().enumerate().fold(0u32, |n, (i, &x)| n | (x as u32) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= c.len() { T.get((n >> (18 - 6 * i) & 63) as usize).map_or('A', |&x| x as char) } else { '=' });
        }
    }
    out
}

/// Set up (or update the password of) the share. Result arrives as `WM_APP_SMB` (Box<Result<bool, String>>: true = on).
pub fn setup(password: String) {
    std::thread::spawn(move || {
        let r = run_elevated(&setup_script(&password, &root().to_string_lossy())).map(|_| true);
        crate::sys::post(crate::sys::WM_APP_SMB, r);
    });
}

pub fn remove() {
    std::thread::spawn(move || {
        let r = run_elevated(&remove_script(&root().to_string_lossy())).map(|_| false);
        crate::sys::post(crate::sys::WM_APP_SMB, r);
    });
}

/// New files the iPhone puts in Inbox reach the shelf (`WM_APP_SMBFILE`, Box<String>).
pub fn watch_inbox() {
    static WATCHING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if WATCHING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return; // one watcher for the life of the app (it outlives a remove + set up again)
    }
    crate::sys::watch_folder(inbox().to_string_lossy().into_owned(), crate::sys::WM_APP_SMBFILE, |p| !p.ends_with(".tmp") && !p.contains("\\~$"), true);
}

/// Put a shelf file in Outbox for the iPhone: a hard link when it can (instant, no space), else a copy.
pub fn to_outbox(path: &str) -> Result<PathBuf, String> {
    let src = std::path::Path::new(path);
    let name = src.file_name().ok_or("Not a file")?.to_string_lossy().into_owned();
    std::fs::create_dir_all(outbox()).map_err(|e| e.to_string())?;
    let dest = crate::share::unique(&outbox(), &name);
    if std::fs::hard_link(src, &dest).is_err() {
        std::fs::copy(src, &dest).map_err(|e| e.to_string())?;
    }
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_quote_safely() {
        let s = setup_script("ab'c", r"C:\Users\O'Brien\Piko Share");
        assert!(s.contains("ConvertTo-SecureString 'ab''c'"));
        assert!(s.contains(r"$root = 'C:\Users\O''Brien\Piko Share'"));
        assert!(s.contains("-EncryptData $true"));
        assert!(s.contains("$_.Profile -match 'Private'"));
        assert!(remove_script("x").contains("Remove-LocalUser -Name 'PikoShare'"));
        for s in [setup_script("p", "x"), remove_script("x")] {
            for old in crate::LEGACY_NAMES {
                assert!(s.contains(&format!("Remove-SmbShare -Name '{old}'")) && s.contains(&format!("Remove-LocalUser -Name '{old}Share'")), "{old}'s share goes too");
            }
        }
        // Files from before a rename move with their folder, newest name first.
        assert!(setup_script("p", "x").contains("foreach ($name in @('Perch Share', 'Islet Share'))"));
    }

    /// PowerShell's own parser accepts both scripts (nothing runs: parse only).
    /// Ignored in the normal run: spawning a child process lets it inherit sockets that other
    /// tests are accepting at that instant (std makes them non-inheritable just after accept),
    /// which resets their connections. Run it alone: `cargo test scripts_parse -- --ignored`.
    #[test]
    #[ignore]
    fn scripts_parse_in_powershell() {
        for (name, script) in [("setup", setup_script("p'w", r"C:\Users\x\Piko Share")), ("remove", remove_script(r"C:\Users\x\Piko Share"))] {
            let f = std::env::temp_dir().join(format!("piko-smb-{name}.ps1"));
            std::fs::write(&f, script).unwrap();
            let check = format!("$e=$null; [void][System.Management.Automation.Language.Parser]::ParseFile('{}', [ref]$null, [ref]$e); $e.Count", f.display());
            let out = std::process::Command::new("powershell").args(["-NoProfile", "-Command", &check]).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "0", "{name}: {}", String::from_utf8_lossy(&out.stdout));
            let _ = std::fs::remove_file(&f);
        }
    }

    #[test]
    fn passwords_are_strong_and_typeable() {
        let a = new_password();
        assert_eq!(a.len(), 20);
        assert!(a.chars().all(|c| c.is_ascii_alphanumeric() && !"0O1lI".contains(c)));
        assert_ne!(a, new_password());
    }

    #[test]
    fn base64_matches_powershell() {
        // [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes('hi')) = aABpAA==
        let u: Vec<u8> = "hi".encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        assert_eq!(base64(&u), "aABpAA==");
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
    }

    #[test]
    fn outbox_links_or_copies() {
        let src = std::env::temp_dir().join("piko-smb-src.txt");
        std::fs::write(&src, b"to the iphone").unwrap();
        let d = to_outbox(&src.to_string_lossy()).unwrap();
        assert_eq!(std::fs::read(&d).unwrap(), b"to the iphone");
        let _ = std::fs::remove_file(&d);
        let _ = std::fs::remove_file(&src);
    }
}
