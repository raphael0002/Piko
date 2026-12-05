//! Runs programs for Automations and Packages (WinGet). Never through a shell: the command
//! line is split by Windows' own rules (`CommandLineToArgvW`) and started directly, hidden,
//! with output captured (bounded) and the real exit code reported. Runs are cancellable.

use std::io::Read;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};

use crate::sys;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// What a run was for, so the app knows how to read the result.
#[derive(Clone, Debug, PartialEq)]
pub enum Tag {
    Automation(usize),
    WingetProbe,
    WingetUpdates,
    WingetSearch(String),
    /// Install or upgrade of a package id.
    WingetInstall { id: String, upgrade: bool },
}

#[derive(Debug)]
pub struct Finished {
    pub id: u64,
    pub tag: Tag,
    /// Exit code; None if it couldn't start or was cancelled.
    pub code: Option<i32>,
    pub output: String,
}

/// Split a Windows command line the way programs themselves do.
pub fn split(cmdline: &str) -> Vec<String> {
    use windows::Win32::UI::Shell::CommandLineToArgvW;
    let t = cmdline.trim();
    if t.is_empty() {
        return Vec::new();
    }
    unsafe {
        let mut n = 0;
        let p = CommandLineToArgvW(&windows::core::HSTRING::from(t), &mut n);
        if p.is_null() {
            return Vec::new();
        }
        let v = (0..n as usize).map(|i| (*p.add(i)).to_string().unwrap_or_default()).collect();
        let _ = windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(p as _)));
        v
    }
}

/// Start `argv` hidden. Returns the process id (for Stop) or why it couldn't start. When it ends,
/// posts `Box<Finished>` as WM_APP_RUN with the last `keep` bytes of stdout + stderr.
pub fn start(id: u64, tag: Tag, argv: Vec<String>, dir: Option<std::path::PathBuf>, keep: usize) -> Result<u32, String> {
    let (prog, args) = argv.split_first().ok_or("Nothing to run")?;
    let mut cmd = Command::new(prog);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).creation_flags(CREATE_NO_WINDOW);
    if let Some(d) = dir.filter(|d| d.is_dir()) {
        cmd.current_dir(d);
    } else if let Some(h) = std::env::var_os("USERPROFILE") {
        cmd.current_dir(h);
    }
    let mut child = cmd.spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => format!("{prog} wasn't found"),
        std::io::ErrorKind::PermissionDenied => format!("Windows blocked {prog}"),
        _ => e.to_string(),
    })?;
    let pid = child.id();
    let (mut out, mut err) = (child.stdout.take(), child.stderr.take());
    std::thread::spawn(move || {
        // stderr on its own thread so neither pipe can fill up and stall the program.
        let e = std::thread::spawn(move || tail(err.as_mut(), keep));
        let mut text = tail(out.as_mut(), keep);
        let errs = e.join().unwrap_or_default();
        if !errs.trim().is_empty() {
            text.push_str(&errs);
        }
        let code = child.wait().ok().and_then(|s| s.code());
        sys::post(sys::WM_APP_RUN, Finished { id, tag, code, output: clean(&text) });
    });
    Ok(pid)
}

/// The last `keep` bytes of a stream (the start of a long log is the least useful part).
fn tail(r: Option<&mut impl Read>, keep: usize) -> String {
    let Some(r) = r else { return String::new() };
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    while let Ok(n) = r.read(&mut chunk) {
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > keep * 2 {
            buf.drain(..buf.len() - keep);
        }
    }
    if buf.len() > keep {
        buf.drain(..buf.len() - keep);
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// Progress spinners redraw with `\r`: keep what each line finally showed.
pub fn clean(s: &str) -> String {
    s.split('\n').map(|l| l.trim_end_matches('\r').rsplit('\r').next().unwrap_or("")).collect::<Vec<_>>().join("\n")
}

/// The last non-empty line, for a one-line status.
pub fn last_line(s: &str) -> String {
    s.lines().map(str::trim).rfind(|l| !l.is_empty() && !l.chars().all(|c| "-\\|/ ".contains(c))).unwrap_or("").chars().take(160).collect()
}

/// Ask a run to stop (user confirmed). Its WM_APP_RUN still arrives, without an exit code.
pub fn stop(pid: u32) -> bool {
    crate::sysmon::stop(pid)
}

// ---------------- WinGet ----------------

#[derive(Clone, Debug, PartialEq)]
pub struct Pkg {
    pub name: String,
    pub id: String,
    pub version: String,
    /// Upgrades: the version available.
    pub available: String,
    pub source: String,
}

fn winget(args: &[&str]) -> Vec<String> {
    std::iter::once("winget").chain(args.iter().copied()).chain(["--disable-interactivity", "--accept-source-agreements"]).map(String::from).collect()
}

pub fn probe_args() -> Vec<String> {
    vec!["winget".into(), "--version".into()]
}

pub fn updates_args() -> Vec<String> {
    winget(&["upgrade", "--include-unknown"])
}

pub fn search_args(q: &str) -> Vec<String> {
    winget(&["search", "--query", q, "--count", "20"])
}

/// Install or upgrade one exact package id. Installers that need administrator rights show
/// Windows' own prompt; nothing is elevated silently.
pub fn install_args(id: &str, upgrade: bool) -> Vec<String> {
    winget(&[if upgrade { "upgrade" } else { "install" }, "--id", id, "--exact", "--silent", "--accept-package-agreements"])
}

/// Parse a WinGet table (`upgrade`, `search`). Columns are found from the header line, which
/// is followed by a line of dashes. Rows end at the first blank or summary line.
pub fn parse_table(out: &str) -> Vec<Pkg> {
    let lines: Vec<&str> = out.lines().collect();
    let Some(h) = lines.iter().position(|l| l.contains("Id") && l.contains("Version") && l.trim_start().starts_with("Name")) else { return Vec::new() };
    if !lines.get(h + 1).is_some_and(|l| l.trim_start().starts_with("---")) {
        return Vec::new();
    }
    let header: Vec<char> = lines[h].chars().collect();
    // Column starts: each word in the header that follows whitespace.
    let mut cols: Vec<(String, usize)> = Vec::new();
    let mut i = 0;
    while i < header.len() {
        if !header[i].is_whitespace() && (i == 0 || header[i - 1].is_whitespace()) {
            let w: String = header[i..].iter().take_while(|c| !c.is_whitespace()).collect();
            cols.push((w, i));
        }
        i += 1;
    }
    let mut out_rows = Vec::new();
    for line in &lines[h + 2..] {
        let ch: Vec<char> = line.chars().collect();
        if line.trim().is_empty() || ch.len() < cols.get(1).map_or(0, |c| c.1) {
            break; // "3 upgrades available." and the like
        }
        // Wide (CJK) characters take two columns in the console layout.
        let mut pos = Vec::with_capacity(ch.len() + 1);
        let mut x = 0;
        for c in &ch {
            pos.push(x);
            x += if (*c as u32) >= 0x1100 && ((*c as u32) <= 0x115F || (0x2E80..=0xA4CF).contains(&(*c as u32)) || (0xAC00..=0xD7A3).contains(&(*c as u32)) || (0xF900..=0xFAFF).contains(&(*c as u32)) || (0xFF00..=0xFF60).contains(&(*c as u32))) { 2 } else { 1 };
        }
        pos.push(x);
        let field = |name: &str| -> String {
            let Some(k) = cols.iter().position(|c| c.0 == name) else { return String::new() };
            let (s, e) = (cols[k].1, cols.get(k + 1).map_or(usize::MAX, |c| c.1));
            ch.iter().zip(&pos).filter(|(_, p)| **p >= s && **p < e).map(|(c, _)| *c).collect::<String>().trim().to_string()
        };
        let p = Pkg { name: field("Name"), id: field("Id"), version: field("Version"), available: field("Available"), source: field("Source") };
        if !p.id.is_empty() {
            out_rows.push(p);
        }
    }
    out_rows
}

/// What a WinGet exit code means, for the error line.
pub fn winget_error(code: i32) -> String {
    match code as u32 {
        0x8A15_0014 => "No package found with that id".into(),
        0x8A15_002B => "No applicable update".into(),
        0x8A15_0011 => "The installer's hash didn't match (download blocked)".into(),
        0x8A15_0101 => "Another installation is in progress".into(),
        0x8A15_0010 | 0x8A15_0109 => "Installer failed or was cancelled".into(),
        0x8A15_0056 => "Needs administrator rights and the prompt was declined".into(),
        c => format!("WinGet error 0x{c:08X}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_like_windows() {
        assert_eq!(split(r#""C:\Program Files\App\app.exe" --x "a b" c"#), vec![r"C:\Program Files\App\app.exe", "--x", "a b", "c"]);
        assert!(split("   ").is_empty());
    }

    #[test]
    fn spinner_lines_collapse() {
        assert_eq!(clean("  - \r  \\ \rDone\r\nnext"), "Done\nnext");
        assert_eq!(last_line("a\nFound it\n \n"), "Found it");
    }

    #[test]
    fn parses_winget_upgrade_table() {
        let out = "   - \r   \\ \rName                           Id                       Version   Available Source\n\
-------------------------------------------------------------------------------------------\n\
Git                            Git.Git                  2.40.0    2.43.0    winget\n\
Microsoft Visual Studio Code   Microsoft.VisualStudioCode 1.84.0  1.85.1    winget\n\
2 upgrades available.\n";
        let rows = parse_table(&clean(out));
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0], Pkg { name: "Git".into(), id: "Git.Git".into(), version: "2.40.0".into(), available: "2.43.0".into(), source: "winget".into() });
        assert_eq!(rows[1].name, "Microsoft Visual Studio Code");
    }

    #[test]
    fn parses_search_table_without_available() {
        let out = "Name    Id            Version Match         Source\n-------------------------------------------------\n7-Zip   7zip.7zip     23.01   Tag: archiver winget\n";
        let rows = parse_table(out);
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].id.as_str(), rows[0].version.as_str(), rows[0].available.as_str()), ("7zip.7zip", "23.01", ""));
    }

    #[test]
    fn runs_and_reports_exit_code() {
        let dir = std::env::temp_dir();
        let r = start(1, Tag::WingetProbe, split("cmd.exe /c exit 3"), Some(dir), 1024);
        assert!(r.is_ok());
        assert!(start(2, Tag::WingetProbe, split("definitely-not-a-program-xyz.exe"), None, 1024).unwrap_err().contains("wasn't found"));
    }

    #[test]
    fn error_codes_read_naturally() {
        assert_eq!(winget_error(0x8A15_0014u32 as i32), "No package found with that id");
        assert!(winget_error(5).starts_with("WinGet error"));
    }
}
