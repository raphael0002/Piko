//! Phone sharing without an app: a small web server on the local network
//! serves one mobile page (`share.html`). The phone sees the shelf and the
//! clipboard history live, copies or downloads with a tap, and sends text and
//! files back. Pairing is a random 128-bit key carried in the QR code.
//!
//! The UI thread owns the data; it `publish`es a snapshot whenever the shelf or
//! clipboard changes. Phone → PC traffic is posted back as `WM_APP_PHONE`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

pub const PORT: u16 = 47800;
const PAGE: &str = include_str!("share.html");
const MAX_TEXT: usize = 1 << 20;

pub enum Incoming {
    Text(String),
    File(String),
    /// "Ping your PC" from the page: the notch says hello.
    Ping,
}

struct State {
    gen: u64,
    shelf: Vec<String>,
    clips: Vec<String>,
    key: String,
}

static STATE: Mutex<State> = Mutex::new(State { gen: 1, shelf: Vec::new(), clips: Vec::new(), key: String::new() });
static CHANGED: Condvar = Condvar::new();
/// Bumped on every stop; an accept loop from an older run exits.
static RUN: AtomicU64 = AtomicU64::new(0);
/// Port of the live listener (0 = not serving).
static LIVE_PORT: AtomicU16 = AtomicU16::new(0);

/// A fresh 128-bit pairing key (OS-seeded hasher keys, so no RNG dependency).
pub fn new_key() -> String {
    // 128 bits from the OS CSPRNG: this key is the only thing guarding the phone link.
    use ring::rand::SecureRandom;
    let mut b = [0u8; 16];
    if ring::rand::SystemRandom::new().fill(&mut b).is_err() {
        // ponytail: fallback only if the OS RNG fails (never seen on Windows); still unguessable per-process.
        use std::hash::{BuildHasher, Hasher};
        for (i, c) in b.chunks_mut(8).enumerate() {
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()) ^ i as u128);
            c.copy_from_slice(&h.finish().to_le_bytes());
        }
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// This PC's best address on the local network (see `lan_ips`).
pub fn lan_ip() -> Option<IpAddr> {
    lan_ips().into_iter().next()
}

/// This PC's IPv4 addresses, best first. The default route alone can't be trusted: a VPN or
/// virtual adapter often owns it (seen live: 10.x on "Ethernet 2" while the phone's Wi-Fi
/// reaches 192.168.1.x). So list every adapter's address and prefer home/office ranges.
pub fn lan_ips() -> Vec<IpAddr> {
    let mut v: Vec<Ipv4Addr> = Vec::new();
    let host = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "localhost".into());
    if let Ok(all) = (host.as_str(), 0).to_socket_addrs() {
        v.extend(all.filter_map(|a| match a.ip() {
            IpAddr::V4(ip) => Some(ip),
            _ => None,
        }));
    }
    if let Some(IpAddr::V4(ip)) = route_ip() {
        v.push(ip);
    }
    v.retain(|ip| !ip.is_loopback() && !ip.is_link_local() && !ip.is_unspecified());
    v.sort_by_key(|ip| (lan_rank(ip), *ip));
    v.dedup();
    v.into_iter().map(IpAddr::V4).collect()
}

/// 0 = 192.168/16, 1 = 172.16/12, 2 = 10/8, 3 = anything else, 4 = CGNAT (100.64/10: Tailscale etc.).
pub(crate) fn lan_rank(ip: &Ipv4Addr) -> u8 {
    match ip.octets() {
        [192, 168, ..] => 0,
        [172, b, ..] if (16..32).contains(&b) => 1,
        [10, ..] => 2,
        [100, b, ..] if (64..128).contains(&b) => 4,
        _ => 3,
    }
}

/// The address the default route would use (no packet is sent).
fn route_ip() -> Option<IpAddr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?; // TEST-NET address: only picks the outgoing interface
    s.local_addr().ok().map(|a| a.ip())
}

/// Start serving. Returns the phone URL (the key rides in the fragment).
pub fn start(key: &str) -> Option<String> {
    // ponytail: dev-only knob; PERCH_SHARE_HOST=127.0.0.1 tests without a firewall prompt.
    let host = std::env::var("PERCH_SHARE_HOST").unwrap_or_else(|_| "0.0.0.0".into());
    let port = start_at(&host, key)?;
    let ip = lan_ip().map_or_else(|| "localhost".to_string(), |ip| ip.to_string());
    Some(format!("http://{ip}:{port}/#{key}"))
}

fn start_at(host: &str, key: &str) -> Option<u16> {
    {
        let mut s = STATE.lock().ok()?;
        if s.key != key {
            s.key = key.to_string();
            s.gen += 1; // phones on the old key get 401 on their next poll
        }
    }
    CHANGED.notify_all();
    let live = LIVE_PORT.load(Ordering::SeqCst);
    if live != 0 {
        return Some(live); // already serving: a new key is all it takes
    }
    let run = RUN.load(Ordering::SeqCst);
    let (listener, port) = (PORT..PORT + 10).find_map(|p| TcpListener::bind((host, p)).ok().map(|l| (l, p)))?;
    LIVE_PORT.store(port, Ordering::SeqCst);
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            if RUN.load(Ordering::SeqCst) != run {
                break; // stopped or restarted: drop the listener
            }
            if let Ok(c) = conn {
                static LIVE: AtomicUsize = AtomicUsize::new(0);
                serve_capped(&LIVE, move || {
                    let _ = serve(c);
                });
            }
        }
    });
    Some(port)
}

/// Run a connection handler on its own thread, at most 32 at once per server: a LAN host
/// opening idle sockets would otherwise pin a thread each until the read timeout. Over the
/// cap the connection is dropped (closed) right away.
pub(crate) fn serve_capped(live: &'static AtomicUsize, f: impl FnOnce() + Send + 'static) {
    const MAX: usize = 32;
    if live.fetch_add(1, Ordering::SeqCst) >= MAX {
        live.fetch_sub(1, Ordering::SeqCst);
        return;
    }
    std::thread::spawn(move || {
        f();
        live.fetch_sub(1, Ordering::SeqCst);
    });
}

/// Stop serving. Never blocks the caller (the UI thread).
pub fn stop() {
    RUN.fetch_add(1, Ordering::SeqCst);
    let port = LIVE_PORT.swap(0, Ordering::SeqCst);
    if port != 0 {
        // Wake the blocked accept so the old loop sees the new run id and drops its socket.
        std::thread::spawn(move || {
            let _ = TcpStream::connect_timeout(&(std::net::Ipv4Addr::LOCALHOST, port).into(), Duration::from_millis(500));
        });
    }
    if let Ok(mut s) = STATE.lock() {
        s.key.clear();
        s.gen += 1;
    }
    CHANGED.notify_all(); // pending long-polls return, the next request gets 401
}

/// New shelf/clipboard snapshot from the UI thread. Cheap when nothing changed.
pub fn publish(shelf: &[String], clips: &[String]) {
    let Ok(mut s) = STATE.lock() else { return };
    if s.shelf == shelf && s.clips == clips {
        return;
    }
    s.shelf = shelf.to_vec();
    s.clips = clips.to_vec();
    s.gen += 1;
    drop(s);
    CHANGED.notify_all();
}

// ---------------- HTTP ----------------

struct Req {
    method: String,
    path: String,
    query: String,
    key: String,
    len: u64,
}

/// One header line, at most `max` bytes. `read_line` alone buffers until a newline arrives,
/// so a peer sending an endless line would grow memory without limit.
pub(crate) fn read_line_capped(r: &mut impl BufRead, max: u64) -> Option<String> {
    let mut s = String::new();
    let n = r.by_ref().take(max + 1).read_line(&mut s).ok()?;
    (n as u64 <= max).then_some(s)
}

fn read_req(r: &mut BufReader<TcpStream>) -> Option<Req> {
    let line = read_line_capped(r, 8192)?;
    let mut it = line.split_whitespace();
    let method = it.next()?.to_string();
    let target = it.next()?.to_string();
    let (path, query) = target.split_once('?').map_or((target.clone(), String::new()), |(p, q)| (p.to_string(), q.to_string()));
    let (mut key, mut len) = (String::new(), 0u64);
    for _ in 0..64 {
        let h = read_line_capped(r, 8192)?;
        if h.is_empty() {
            return None;
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((n, v)) = h.split_once(':') {
            match n.trim().to_ascii_lowercase().as_str() {
                "x-key" => key = v.trim().to_string(),
                "content-length" => len = v.trim().parse().ok()?,
                _ => {}
            }
        }
    }
    if key.is_empty() {
        key = param(&query, "k").unwrap_or_default(); // file links can't send headers
    }
    Some(Req { method, path, query, key, len })
}

fn param(q: &str, name: &str) -> Option<String> {
    q.split('&').find_map(|kv| kv.split_once('=').filter(|(k, _)| *k == name).map(|(_, v)| pct_decode(v)))
}

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn respond(w: &mut TcpStream, status: &str, ctype: &str, body: &[u8]) -> std::io::Result<()> {
    write!(
        w,
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    w.write_all(body)
}

/// Constant-time key check.
fn authorized(k: &str) -> bool {
    let Ok(s) = STATE.lock() else { return false };
    let (a, b) = (s.key.as_bytes(), k.as_bytes());
    !a.is_empty() && a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn serve(stream: TcpStream) -> std::io::Result<()> {
    let w = stream.try_clone()?;
    let r = answer(stream);
    // Lingering close: end our side, then let the client finish before the socket goes. Closing
    // with unread input makes Windows reset the connection, which can cut a reply short.
    let _ = w.shutdown(std::net::Shutdown::Write);
    let _ = w.set_read_timeout(Some(Duration::from_millis(500)));
    let mut sink = [0u8; 4096];
    let mut rd = &w;
    for _ in 0..64 {
        if !matches!(rd.read(&mut sink), Ok(n) if n > 0) {
            break;
        }
    }
    r
}

fn answer(stream: TcpStream) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    stream.set_write_timeout(Some(Duration::from_secs(60)))?;
    stream.set_nodelay(true)?;
    let mut w = stream.try_clone()?;
    let mut r = BufReader::with_capacity(64 * 1024, stream);
    let Some(req) = read_req(&mut r) else { return Ok(()) };
    if let Some((_, ctype, body)) = ICONS.iter().find(|a| req.method == "GET" && a.0 == req.path) {
        return respond(&mut w, "200 OK", ctype, body);
    }
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/") => respond(&mut w, "200 OK", "text/html; charset=utf-8", PAGE.as_bytes()),
        ("GET", "/manifest.webmanifest") => respond(&mut w, "200 OK", "application/manifest+json", MANIFEST.as_bytes()),
        _ if !authorized(&req.key) => respond(&mut w, "401 Unauthorized", "text/plain", b"pair again"),
        ("GET", "/api/state") => {
            let since: u64 = param(&req.query, "since").and_then(|v| v.parse().ok()).unwrap_or(0);
            let body = wait_state(since);
            respond(&mut w, "200 OK", "application/json", body.as_bytes())
        }
        ("GET", p) if p.starts_with("/f/") => send_file(&mut w, &req),
        // For iPhone Shortcuts ("Get Contents of URL" + header X-Key): plain answers, no JSON to dig through.
        ("GET", "/api/clipboard") => {
            let text = STATE.lock().ok().and_then(|s| s.clips.first().cloned()).unwrap_or_default();
            respond(&mut w, "200 OK", "text/plain; charset=utf-8", text.as_bytes())
        }
        ("GET", "/api/latest") => {
            // The newest shelf file, under its own name.
            let first = STATE.lock().ok().and_then(|s| s.shelf.first().cloned());
            match first {
                Some(p) => send_file(&mut w, &Req { path: format!("/f/0/{}", pct_encode(&file_name(&p))), ..req }),
                None => respond(&mut w, "404 Not Found", "text/plain", b"the shelf is empty"),
            }
        }
        ("POST", "/api/text") => {
            if req.len as usize > MAX_TEXT {
                return respond(&mut w, "413 Payload Too Large", "text/plain", b"");
            }
            let mut buf = vec![0; req.len as usize];
            r.read_exact(&mut buf)?;
            let t = String::from_utf8_lossy(&buf).into_owned();
            if !t.trim().is_empty() {
                crate::sys::post(crate::sys::WM_APP_PHONE, Incoming::Text(t));
            }
            respond(&mut w, "200 OK", "application/json", b"{}")
        }
        ("POST", "/api/ping") => {
            crate::sys::post(crate::sys::WM_APP_PHONE, Incoming::Ping);
            respond(&mut w, "200 OK", "application/json", b"{}")
        }
        ("POST", "/api/file") => {
            let name = safe_name(&param(&req.query, "name").unwrap_or_default());
            match receive(&mut r, req.len, &name) {
                Ok(path) => {
                    crate::sys::post(crate::sys::WM_APP_PHONE, Incoming::File(path.to_string_lossy().into_owned()));
                    respond(&mut w, "200 OK", "application/json", b"{}")
                }
                Err(_) => respond(&mut w, "500 Internal Server Error", "text/plain", b"save failed"),
            }
        }
        _ => respond(&mut w, "404 Not Found", "text/plain", b""),
    }
}

/// Long-poll: answers at once if the phone is behind, else waits up to 25 s for a change.
fn wait_state(since: u64) -> String {
    let Ok(mut s) = STATE.lock() else { return "{}".into() };
    if s.gen == since {
        s = match CHANGED.wait_timeout_while(s, Duration::from_secs(25), |s| s.gen == since) {
            Ok((g, _)) => g,
            Err(_) => return "{}".into(),
        };
    }
    let (gen, shelf, clips) = (s.gen, s.shelf.clone(), s.clips.clone());
    drop(s); // no file-system calls under the lock
    let shelf: Vec<serde_json::Value> = shelf
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let m = std::fs::metadata(p).ok();
            serde_json::json!({
                "i": i,
                "name": file_name(p),
                "size": m.as_ref().map_or(0, |m| m.len()),
                "dir": m.as_ref().is_some_and(|m| m.is_dir()),
                "img": is_image(p),
                // Modified, in seconds since 1970: "2 min ago" on the page.
                "t": m.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs()),
            })
        })
        .collect();
    serde_json::json!({ "gen": gen, "pc": pc_name(), "shelf": shelf, "clips": clips }).to_string()
}

fn send_file(w: &mut TcpStream, req: &Req) -> std::io::Result<()> {
    // /f/<index>/<name>: the name must still match, so a stale link never serves another file.
    let mut parts = req.path[3..].splitn(2, '/');
    let idx: usize = parts.next().and_then(|i| i.parse().ok()).unwrap_or(usize::MAX);
    let name = pct_decode(parts.next().unwrap_or(""));
    let path = STATE.lock().ok().and_then(|s| s.shelf.get(idx).cloned()).filter(|p| file_name(p) == name);
    let Some(path) = path else { return respond(w, "404 Not Found", "text/plain", b"gone") };
    let Ok(mut f) = std::fs::File::open(&path) else { return respond(w, "404 Not Found", "text/plain", b"") };
    let len = f.metadata()?.len();
    let inline = param(&req.query, "view").is_some();
    write!(
        w,
        "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {len}\r\nCache-Control: private, max-age=60\r\nX-Content-Type-Options: nosniff\r\nContent-Disposition: {}; filename*=UTF-8''{}\r\nConnection: close\r\n\r\n",
        mime(&path),
        if inline { "inline" } else { "attachment" },
        pct_encode(&name)
    )?;
    std::io::copy(&mut f, w)?;
    Ok(())
}

/// Stream an upload to Downloads\Perch through a .part file, so a dropped connection leaves nothing half-written.
fn receive(r: &mut BufReader<TcpStream>, len: u64, name: &str) -> std::io::Result<PathBuf> {
    let dir = inbox();
    std::fs::create_dir_all(&dir)?;
    #[cfg(not(test))]
    if crate::sys::free_space(&dir).is_some_and(|free| len.saturating_add(512 << 20) > free) {
        return Err(std::io::ErrorKind::StorageFull.into()); // never fill the disk
    }
    let (dest, part, mut f) = reserve(&dir, name)?;
    let copied = std::io::copy(&mut r.take(len), &mut f)?;
    drop(f);
    if copied != len {
        let _ = std::fs::remove_file(&part);
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    std::fs::rename(&part, &dest)?;
    mark_downloaded(&dest);
    Ok(dest)
}

/// A free name for an incoming file plus its freshly created `.part` (`create_new`: an existing
/// file is never truncated, and two uploads of the same name never share one `.part`).
pub(crate) fn reserve(dir: &Path, name: &str) -> std::io::Result<(PathBuf, PathBuf, std::fs::File)> {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    for n in 1..1000 {
        let dest = dir.join(if n == 1 { name.to_string() } else { format!("{stem} ({n}){ext}") });
        if dest.exists() {
            continue;
        }
        let part = PathBuf::from(format!("{}.part", dest.to_string_lossy()));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&part) {
            Ok(f) => return Ok((dest, part, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

pub(crate) fn unique(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    if !p.exists() {
        return p;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    (2..1000).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|p| !p.exists()).unwrap_or(p)
}

/// A file a phone sent that would run code if opened: a click shows it in its folder instead.
pub(crate) fn is_risky_download(p: &str) -> bool {
    // Anything Windows runs, installs, mounts or hands to a script/shell handler on double-click.
    const RISKY: &[&str] = &[
        "exe", "msi", "msix", "msixbundle", "appx", "appxbundle", "appinstaller", "msp", "mst", "bat", "cmd", "com", "scr", "pif", "ps1", "psm1", "psd1", "ps1xml", "vbs", "vbe", "js", "jse", "wsf", "wsh", "hta", "lnk",
        "url", "reg", "cpl", "jar", "msc", "scf", "chm", "gadget", "application", "appref-ms", "library-ms", "search-ms", "searchconnector-ms", "settingcontent-ms", "diagcab", "dll", "sys", "inf", "xll", "docm",
        "dotm", "xlsm", "xltm", "xlam", "pptm", "potm", "ppam", "iso", "img", "vhd", "vhdx", "website", "xbap", "ws", "wsc",
    ];
    let path = Path::new(p);
    path.starts_with(inbox()) && RISKY.contains(&ext(p).as_str()) && path.is_file()
}

/// Mark a received file as downloaded from the internet (Mark of the Web), so SmartScreen,
/// Defender and Office check it before it runs or opens with macros. Best effort (NTFS only).
pub(crate) fn mark_downloaded(p: &Path) {
    let _ = std::fs::write(format!("{}:Zone.Identifier", p.display()), "[ZoneTransfer]\r\nZoneId=3\r\n");
}

/// File names from the phone: no paths, no reserved characters or device names, never empty.
pub fn safe_name(n: &str) -> String {
    let base = n.rsplit(['/', '\\']).next().unwrap_or("");
    let clean: String = base.chars().filter(|c| !matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') && !c.is_control()).collect();
    let clean: String = clean.trim().trim_matches('.').trim().chars().take(120).collect();
    let stem = clean.split('.').next().unwrap_or("").trim().to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || ((stem.starts_with("COM") || stem.starts_with("LPT")) && stem.len() == 4);
    if clean.is_empty() || reserved { format!("from-phone-{}", crate::store::now_ms()) } else { clean }
}

#[cfg(not(test))]
pub(crate) fn inbox() -> PathBuf {
    downloads().join("Perch")
}

#[cfg(test)]
pub(crate) fn inbox() -> PathBuf {
    std::env::temp_dir().join("perch-share-test")
}

#[cfg(not(test))]
fn downloads() -> PathBuf {
    use windows::Win32::UI::Shell::{FOLDERID_Downloads, KNOWN_FOLDER_FLAG, SHGetKnownFolderPath};
    unsafe {
        if let Ok(p) = SHGetKnownFolderPath(&FOLDERID_Downloads, KNOWN_FOLDER_FLAG(0), None) {
            let s = p.to_string().unwrap_or_default();
            windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
            if !s.is_empty() {
                return PathBuf::from(s);
            }
        }
    }
    PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join("Downloads")
}

fn file_name(p: &str) -> String {
    Path::new(p).file_name().map_or_else(|| p.to_string(), |n| n.to_string_lossy().into_owned())
}

fn ext(p: &str) -> String {
    Path::new(p).extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

fn is_image(p: &str) -> bool {
    matches!(ext(p).as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "avif")
}

fn mime(p: &str) -> &'static str {
    match ext(p).as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "heic" => "image/heic",
        "avif" => "image/avif",
        "pdf" => "application/pdf",
        "txt" | "md" | "log" | "csv" => "text/plain; charset=utf-8",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

fn pct_encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn pc_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into())
}

const MANIFEST: &str = r##"{"name":"Perch","short_name":"Perch","start_url":"/","display":"standalone","background_color":"#0B0B14","theme_color":"#0B0B14","icons":[{"src":"/icon-192.png","sizes":"192x192","type":"image/png"},{"src":"/icon-512.png","sizes":"512x512","type":"image/png"},{"src":"/maskable-512.png","sizes":"512x512","type":"image/png","purpose":"maskable"}]}"##;
/// The logo kit's web icons (brand/perch-logo/04-web-favicon) and the header mark. Served
/// without the key: they're the same for everyone.
const ICONS: [(&str, &str, &[u8]); 6] = [
    ("/icon.svg", "image/svg+xml", include_bytes!("../brand/perch-logo/04-web-favicon/favicon.svg")),
    ("/apple-touch-icon.png", "image/png", include_bytes!("../brand/perch-logo/04-web-favicon/apple-touch-icon.png")),
    ("/icon-192.png", "image/png", include_bytes!("../brand/perch-logo/04-web-favicon/icon-192.png")),
    ("/icon-512.png", "image/png", include_bytes!("../brand/perch-logo/04-web-favicon/icon-512.png")),
    ("/maskable-512.png", "image/png", include_bytes!("../brand/perch-logo/04-web-favicon/maskable-512.png")),
    ("/mark.svg", "image/svg+xml", include_bytes!("../brand/perch-logo/01-logo/svg/perch-small-black.svg")),
];
/// The 512 px app icon: the setup window's mark.
pub(crate) const APP_ICON_PNG: &[u8] = include_bytes!("../brand/perch-logo/02-app-icon/png/perch-app-icon-gradient-512.png");

#[cfg(test)]
mod tests {
    #[test]
    fn incoming_files_never_reuse_a_part_or_clobber() {
        let dir = std::env::temp_dir().join(format!("perch-reserve-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt.part"), b"someone else's upload").unwrap();
        let (dest, part, _f) = super::reserve(&dir, "a.txt").unwrap();
        assert_eq!(dest, dir.join("a (2).txt"), "a live .part is skipped, never truncated");
        assert_eq!(std::fs::read(dir.join("a.txt.part")).unwrap(), b"someone else's upload");
        let (dest2, _, _) = super::reserve(&dir, "a.txt").unwrap();
        assert_ne!(dest2, dest, "two uploads of one name get two names");
        drop(_f);
        let _ = std::fs::remove_file(part);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn share_keys_are_random_128_bit_hex() {
        let (a, b) = (super::new_key(), super::new_key());
        assert_eq!(a.len(), 32);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn programs_from_phones_are_flagged() {
        let dir = super::inbox();
        std::fs::create_dir_all(&dir).unwrap();
        for (name, risky) in [("setup.EXE", true), ("run.ps1", true), ("photo.jpg", false)] {
            let p = dir.join(name);
            std::fs::write(&p, b"x").unwrap();
            assert_eq!(super::is_risky_download(&p.to_string_lossy()), risky, "{name}");
            let _ = std::fs::remove_file(&p);
        }
        // the same program elsewhere (the user's own file) opens normally
        let own = std::env::temp_dir().join("perch-own-tool.exe");
        std::fs::write(&own, b"x").unwrap();
        assert!(!super::is_risky_download(&own.to_string_lossy()));
        let _ = std::fs::remove_file(&own);
    }

    #[test]
    fn endless_header_lines_are_refused() {
        let mut r = std::io::Cursor::new(vec![b'a'; 100_000]);
        assert!(super::read_line_capped(&mut r, 8192).is_none(), "no newline within 8 KB: refused, not buffered");
        let mut r = std::io::Cursor::new(b"Host: x\r\n".to_vec());
        assert_eq!(super::read_line_capped(&mut r, 8192).as_deref(), Some("Host: x\r\n"));
    }

    #[test]
    fn home_networks_beat_vpn_addresses() {
        let mut v: Vec<std::net::Ipv4Addr> = ["10.239.64.183", "100.101.1.2", "192.168.1.12", "172.20.0.5"].iter().map(|s| s.parse().unwrap()).collect();
        v.sort_by_key(|ip| (super::lan_rank(ip), *ip));
        assert_eq!(v[0].to_string(), "192.168.1.12");
        assert_eq!(v[3].to_string(), "100.101.1.2");
        assert!(super::lan_ips().iter().all(|ip| !ip.is_loopback()));
    }

    use super::*;

    #[test]
    fn names_from_the_phone_are_safe() {
        assert_eq!(safe_name("../../Windows/evil.exe"), "evil.exe");
        assert_eq!(safe_name("C:\\x\\a:b?.txt"), "ab.txt");
        assert!(safe_name("CON.txt").starts_with("from-phone-"));
        assert!(safe_name("com1").starts_with("from-phone-"));
        assert!(safe_name("...").starts_with("from-phone-"));
        assert_eq!(safe_name("photo 1.jpg"), "photo 1.jpg");
        assert_eq!(safe_name("console.log"), "console.log");
    }

    #[test]
    fn query_decoding() {
        assert_eq!(param("name=IMG%201.HEIC&k=ab", "name").as_deref(), Some("IMG 1.HEIC"));
        assert_eq!(param("name=%E2%9C%93.txt", "name").as_deref(), Some("✓.txt"));
        assert_eq!(pct_decode("100%"), "100%");
        assert_eq!(pct_decode("%4"), "%4");
        assert_eq!(pct_encode("a b✓"), "a%20b%E2%9C%93");
    }

    /// Serves the phone page with a sample shelf and clipboard on 127.0.0.1, key `preview`, for
    /// `PERCH_PREVIEW_SECS` seconds, to look at in a browser. Prints the URL.
    #[test]
    #[ignore = "serves the page for a while"]
    fn preview_page() {
        let Some(secs) = std::env::var("PERCH_PREVIEW_SECS").ok().and_then(|s| s.parse::<u64>().ok()) else { return };
        let dir = std::env::temp_dir().join("perch-preview");
        std::fs::create_dir_all(&dir).unwrap();
        let mut shelf = Vec::new();
        for (name, bytes) in [
            ("Hero shot.png", &include_bytes!("../brand/perch-logo/02-app-icon/png/perch-app-icon-gradient-512.png")[..]),
            ("Quarterly report.pdf", &b"%PDF-1.4 sample"[..]),
            ("Trip photos.zip", &[0u8; 2_400_000][..]),
        ] {
            let p = dir.join(name);
            std::fs::write(&p, bytes).unwrap();
            shelf.push(p.to_string_lossy().into_owned());
        }
        let port = start_at("127.0.0.1", "preview").expect("bind");
        publish(&shelf, &["https://github.com/raphael0002/Piko".into(), "Meet at 6:30 by the north entrance. Bring the tickets!".into(), "cargo build --release --locked".into()]);
        println!("http://127.0.0.1:{port}/#preview");
        std::thread::sleep(Duration::from_secs(secs));
    }

    fn http(port: u16, req: &str, body: &[u8]) -> (u16, Vec<u8>) {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(req.as_bytes()).unwrap();
        s.write_all(body).unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap_or_else(|e| panic!("{}: {e} after {} bytes", req.lines().next().unwrap_or(""), out.len()));
        let split = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let status = String::from_utf8_lossy(&out[9..12]).parse().unwrap();
        (status, out[split + 4..].to_vec())
    }

    /// The real server over loopback: page, auth, live long-poll, download, upload, text, stop.
    #[test]
    fn phone_round_trip() {
        let key = new_key();
        let port = start_at("127.0.0.1", &key).expect("bind");
        let dir = std::env::temp_dir().join("perch-share-src");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("hello world.txt");
        std::fs::write(&file, b"shelf bytes").unwrap();
        publish(&[file.to_string_lossy().into_owned()], &["first clip".into()]);

        let (st, page) = http(port, "GET / HTTP/1.1\r\n\r\n", b"");
        assert_eq!(st, 200);
        assert!(String::from_utf8_lossy(&page).contains("<title>Perch</title>"));
        let (st, icon) = http(port, "GET /icon.svg HTTP/1.1\r\n\r\n", b"");
        assert_eq!(st, 200);
        assert_eq!(icon, ICONS[0].2);
        let (st, touch_icon) = http(port, "GET /apple-touch-icon.png HTTP/1.1\r\n\r\n", b"");
        assert_eq!(st, 200);
        assert_eq!(touch_icon, include_bytes!("../brand/perch-logo/04-web-favicon/apple-touch-icon.png"));
        let (st, manifest) = http(port, "GET /manifest.webmanifest HTTP/1.1\r\n\r\n", b"");
        assert_eq!(st, 200);
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&manifest).unwrap()["theme_color"], "#0B0B14");
        for (path, _, body) in &ICONS {
            assert_eq!(&http(port, &format!("GET {path} HTTP/1.1\r\n\r\n"), b"").1, body, "{path}");
        }

        assert_eq!(http(port, "GET /api/state?since=0 HTTP/1.1\r\n\r\n", b"").0, 401);
        assert_eq!(http(port, "GET /api/state?since=0 HTTP/1.1\r\nX-Key: wrong\r\n\r\n", b"").0, 401);

        let get = |since: u64| {
            let (st, b) = http(port, &format!("GET /api/state?since={since} HTTP/1.1\r\nX-Key: {key}\r\n\r\n"), b"");
            assert_eq!(st, 200);
            serde_json::from_slice::<serde_json::Value>(&b).unwrap()
        };
        let s = get(0);
        assert_eq!(s["clips"][0], "first clip");
        assert_eq!(s["shelf"][0]["name"], "hello world.txt");
        assert_eq!(s["shelf"][0]["size"], 11);
        let gen = s["gen"].as_u64().unwrap();

        // Long-poll wakes the moment the PC copies something.
        let f2 = file.to_string_lossy().into_owned();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            publish(&[f2], &["second clip".into(), "first clip".into()]);
        });
        let t = std::time::Instant::now();
        let s = get(gen);
        assert!(t.elapsed() < Duration::from_secs(2), "long-poll was slow: {:?}", t.elapsed());
        assert_eq!(s["clips"][0], "second clip");

        // Download by index + name; a stale name is refused.
        let (st, b) = http(port, &format!("GET /f/0/hello%20world.txt?k={key} HTTP/1.1\r\n\r\n"), b"");
        assert_eq!((st, b.as_slice()), (200, &b"shelf bytes"[..]));
        assert_eq!(http(port, &format!("GET /f/0/other.txt?k={key} HTTP/1.1\r\n\r\n"), b"").0, 404);

        // iPhone Shortcuts: newest clip as plain text, newest shelf file by itself; both need the key.
        let (st, b) = http(port, &format!("GET /api/clipboard HTTP/1.1\r\nX-Key: {key}\r\n\r\n"), b"");
        assert_eq!((st, b.as_slice()), (200, &b"second clip"[..]));
        assert_eq!(http(port, "GET /api/clipboard HTTP/1.1\r\n\r\n", b"").0, 401);
        let (st, b) = http(port, &format!("GET /api/latest HTTP/1.1\r\nX-Key: {key}\r\n\r\n"), b"");
        assert_eq!((st, b.as_slice()), (200, &b"shelf bytes"[..]));
        assert_eq!(http(port, "GET /api/latest HTTP/1.1\r\nX-Key: nope\r\n\r\n", b"").0, 401);

        // Upload: path tricks are stripped, bytes land intact.
        let body = vec![7u8; 300_000];
        let (st, _) = http(port, &format!("POST /api/file?name=..%2F..%2Fpic.jpg HTTP/1.1\r\nX-Key: {key}\r\nContent-Length: {}\r\n\r\n", body.len()), &body);
        assert_eq!(st, 200);
        let saved = inbox().join("pic.jpg");
        assert_eq!(std::fs::read(&saved).unwrap(), body);
        let zone = std::fs::read_to_string(format!("{}:Zone.Identifier", saved.display())).unwrap();
        assert!(zone.contains("ZoneId=3"), "uploads carry the Mark of the Web");
        let _ = std::fs::remove_file(&saved);

        let (st, _) = http(port, &format!("POST /api/text HTTP/1.1\r\nX-Key: {key}\r\nContent-Length: 5\r\n\r\n"), b"hi pc");
        assert_eq!(st, 200);

        stop();
        // After stop: refused, reset, or 401 are all fine; a 200 is not.
        let after = (|| -> std::io::Result<Vec<u8>> {
            let mut s = TcpStream::connect(("127.0.0.1", port))?;
            s.write_all(format!("GET /api/state HTTP/1.1\r\nX-Key: {key}\r\n\r\n").as_bytes())?;
            let mut out = Vec::new();
            s.read_to_end(&mut out)?;
            Ok(out)
        })();
        assert!(after.map_or(true, |o| !o.starts_with(b"HTTP/1.1 200")), "still serving after stop");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keys_are_long_and_fresh() {
        let (a, b) = (new_key(), new_key());
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
    }
}
