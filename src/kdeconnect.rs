//! Android phone link through the open KDE Connect protocol (v8,
//! https://invent.kde.org/network/kdeconnect-kde). The phone runs the free KDE
//! Connect app; once paired, the clipboard syncs both ways by itself, phone
//! notifications show in the notch, and files and text go both ways.
//!
//! - Discovery: identity packets (one JSON object + "\n") broadcast on UDP 1716.
//!   Whoever hears one opens TCP to the sender's `tcpPort` and sends its own
//!   identity in the clear.
//! - Then TLS on that socket with the roles flipped: the side that *connected* is
//!   the TLS server. Both present self-signed certificates (CN = device id). Once
//!   paired, a phone is pinned to its certificate's SHA-256.
//! - File payloads use a second TLS connection to a port named in the packet; the
//!   side that listens is the TLS server.
//!
//! Worker threads only; the UI hears about it through `WM_APP_KDE`.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use rustls::pki_types::{CertificateDer, ServerName};
use serde_json::{json, Value};

use crate::localsend::{client_config, fingerprint, hex, hex_decode, server_config, Identity};

pub const PORT: u16 = 1716;
const LAST_PORT: u16 = 1764;
const PAYLOAD_PORTS: std::ops::RangeInclusive<u16> = 1739..=1764;
/// What Islet handles / sends. The phone only enables plugins both sides list.
const IN: [&str; 4] = ["kdeconnect.ping", "kdeconnect.clipboard", "kdeconnect.share.request", "kdeconnect.notification"];
const OUT: [&str; 3] = ["kdeconnect.ping", "kdeconnect.clipboard", "kdeconnect.share.request"];

/// A phone that is connected right now.
#[derive(Clone, Debug, PartialEq)]
pub struct Phone {
    pub id: String,
    pub name: String,
    pub paired: bool,
}

#[derive(Clone, Debug)]
pub enum Event {
    Phones(Vec<Phone>),
    /// The phone asks to pair: answer with `answer_pair`.
    PairRequest { id: String, name: String },
    /// Now paired: save (id, name, fingerprint).
    Paired { id: String, name: String, fingerprint: String },
    Unpaired { id: String },
    Clipboard { name: String, text: String },
    Text { name: String, text: String },
    Received { name: String, path: String },
    Notification { app: String, title: String, text: String },
    Ping { name: String },
    Sent { to: String, error: Option<String> },
    /// Something to tell the user (title, detail).
    Notice(String, String),
}

#[cfg(not(test))]
fn post(e: Event) {
    crate::sys::post(crate::sys::WM_APP_KDE, e);
}
#[cfg(test)]
static SEEN: Mutex<Vec<Event>> = Mutex::new(Vec::new());
#[cfg(test)]
fn post(e: Event) {
    SEEN.lock().unwrap().push(e);
}

// ---------------- identity ----------------

/// Load (or create) this PC's device id and certificate; the key is DPAPI-encrypted.
fn identity(name: &str) -> Option<(String, Identity)> {
    #[cfg(not(test))]
    let path = std::path::PathBuf::from(std::env::var_os("APPDATA")?).join("Islet").join("kdeconnect.json");
    #[cfg(test)]
    let path = std::env::temp_dir().join("islet-kde-test").join("kdeconnect.json");
    let saved = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok());
    let loaded = saved.and_then(|v| Some((v["id"].as_str()?.to_string(), hex_decode(v["cert"].as_str()?)?, hex_decode(&crate::sys::unprotect(v["key"].as_str()?)?)?)));
    let (id, cert, key) = match loaded {
        Some(t) => t,
        None => {
            let id = new_id();
            let (cert, key) = make_cert(&id)?;
            let _ = std::fs::create_dir_all(path.parent()?);
            let doc = json!({ "id": id, "cert": hex(&cert), "key": crate::sys::protect(&hex(&key)) });
            let _ = std::fs::write(&path, doc.to_string());
            (id, cert, key)
        }
    };
    Some((id, Identity { alias: name.to_string(), fingerprint: fingerprint(&cert), cert: CertificateDer::from(cert), key }))
}

/// 32 random hex digits: what protocol v8 expects of a device id.
fn new_id() -> String {
    let mut b = [0u8; 16];
    let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b);
    hex(&b)
}

/// Self-signed certificate the way KDE Connect makes them (CN = device id).
fn make_cert(id: &str) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut p = rcgen::CertificateParams::new(Vec::<String>::new()).ok()?;
    p.distinguished_name = rcgen::DistinguishedName::new();
    p.distinguished_name.push(rcgen::DnType::CommonName, id);
    p.distinguished_name.push(rcgen::DnType::OrganizationName, "KDE");
    p.distinguished_name.push(rcgen::DnType::OrganizationalUnitName, "KDE Connect");
    let key = rcgen::KeyPair::generate().ok()?;
    let cert = p.self_signed(&key).ok()?;
    Some((cert.der().to_vec(), key.serialize_der()))
}

fn packet(kind: &str, body: Value) -> String {
    let mut s = json!({ "id": crate::store::now_ms(), "type": kind, "body": body }).to_string();
    s.push('\n');
    s
}

fn identity_packet(s: &State) -> String {
    packet(
        "kdeconnect.identity",
        json!({
            "deviceId": s.id, "deviceName": s.me.alias, "deviceType": "desktop", "protocolVersion": 8,
            "incomingCapabilities": IN, "outgoingCapabilities": OUT, "tcpPort": s.port,
        }),
    )
}

fn pair_packet(pair: bool) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    packet("kdeconnect.pair", json!({ "pair": pair, "timestamp": now }))
}

/// Who a device says it is.
#[derive(Clone, Debug)]
struct Peer {
    id: String,
    name: String,
    port: u16,
    version: u64,
}

fn peer_identity(v: &Value) -> Option<Peer> {
    if v["type"] != "kdeconnect.identity" {
        return None;
    }
    let b = &v["body"];
    let id = b["deviceId"].as_str()?;
    if id.is_empty() || id.len() > 64 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return None;
    }
    Some(Peer {
        id: id.to_string(),
        name: clean_name(b["deviceName"].as_str().unwrap_or("Phone")),
        port: b["tcpPort"].as_u64().filter(|p| (1..=65535).contains(p)).unwrap_or(PORT as u64) as u16,
        version: b["protocolVersion"].as_u64().unwrap_or(7),
    })
}

fn clean_name(n: &str) -> String {
    let n: String = n.chars().filter(|c| !c.is_control()).take(40).collect();
    if n.trim().is_empty() { "Phone".into() } else { n.trim().to_string() }
}

// ---------------- shared state ----------------

struct Conn {
    name: String,
    fp: String,
    out: mpsc::Sender<String>,
}

struct State {
    id: String,
    me: Identity,
    server: Arc<rustls::ServerConfig>,
    client: Arc<rustls::ClientConfig>,
    port: u16,
    /// Paired phones: device id → certificate fingerprint.
    paired: HashMap<String, String>,
    conns: HashMap<String, Conn>,
    /// Pair requests waiting for the user's answer.
    asked: HashSet<String>,
    /// One-time pairing secret carried by the QR code: a phone that knows it was
    /// physically in front of this screen, so it pairs without a prompt.
    token: String,
    /// Last clipboard text sent to phones: Windows often reports one copy several times.
    last_clip: String,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static RUN: AtomicU64 = AtomicU64::new(0);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.lock().ok()?.as_mut().map(f)
}

fn publish() {
    if let Some(list) = with(|s| s.conns.iter().map(|(id, c)| Phone { id: id.clone(), name: c.name.clone(), paired: s.paired.contains_key(id) }).collect()) {
        post(Event::Phones(list));
    }
}

/// Turn the phone link on. `paired` = (device id, certificate fingerprint).
pub fn start(name: &str, paired: Vec<(String, String)>) -> bool {
    start_at(name, paired, "0.0.0.0")
}

fn start_at(name: &str, paired: Vec<(String, String)>, host: &str) -> bool {
    stop();
    let run = RUN.fetch_add(1, Ordering::SeqCst) + 1;
    let Some((id, me)) = identity(name) else { return false };
    let (Some(server), Some(client)) = (server_config(&me), client_config(&me)) else { return false };
    let Some((listener, port)) = (PORT..=LAST_PORT).find_map(|p| TcpListener::bind((host, p)).ok().map(|l| (l, p))) else { return false };
    if let Ok(mut s) = STATE.lock() {
        *s = Some(State { id, me, server, client, port, paired: paired.into_iter().collect(), conns: HashMap::new(), asked: HashSet::new(), token: new_id(), last_clip: String::new() });
    }
    std::thread::spawn(move || {
        for c in listener.incoming() {
            if RUN.load(Ordering::SeqCst) != run {
                break;
            }
            if let Ok(c) = c {
                std::thread::spawn(move || {
                    let _ = accept(c, run);
                });
            }
        }
    });
    if host == "0.0.0.0" {
        // Best effort: the KDE Connect desktop app on this PC would own the port.
        if let Ok(sock) = UdpSocket::bind(("0.0.0.0", PORT)) {
            let _ = sock.set_read_timeout(Some(Duration::from_millis(800)));
            std::thread::spawn(move || listen_udp(sock, run));
        }
        announce();
    }
    true
}

pub fn stop() {
    RUN.fetch_add(1, Ordering::SeqCst);
    let port = with(|s| s.port);
    if let Ok(mut s) = STATE.lock() {
        *s = None; // drops every connection's queue; their loops end on the next tick
    }
    if let Some(p) = port {
        // wake the accept loop so it notices
        std::thread::spawn(move || {
            let _ = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, p)), Duration::from_millis(300));
        });
    }
}

pub fn set_paired(p: Vec<(String, String)>) {
    with(|s| s.paired = p.into_iter().collect());
    publish();
}

/// Broadcast "here I am": phones with KDE Connect open connect back.
pub fn announce() {
    let Some(msg) = with(|s| identity_packet(s)) else { return };
    if let Ok(sock) = UdpSocket::bind(("0.0.0.0", 0)) {
        let _ = sock.set_broadcast(true);
        let _ = sock.send_to(msg.as_bytes(), (Ipv4Addr::BROADCAST, PORT));
    }
}

fn listen_udp(sock: UdpSocket, run: u64) {
    let mut buf = vec![0u8; 8192];
    while RUN.load(Ordering::SeqCst) == run {
        let Ok((n, from)) = sock.recv_from(&mut buf) else { continue };
        let Ok(v) = serde_json::from_slice::<Value>(buf[..n].trim_ascii()) else { continue };
        let Some(peer) = peer_identity(&v) else { continue };
        if with(|s| peer.id == s.id || s.conns.contains_key(&peer.id)).unwrap_or(true) {
            continue; // ourselves, or already connected
        }
        let ip = from.ip();
        std::thread::spawn(move || {
            let _ = dial(ip, peer, run);
        });
    }
}

// ---------------- connections ----------------

/// We heard their broadcast: connect, introduce ourselves, then be the TLS server.
fn dial(ip: IpAddr, peer: Peer, run: u64) -> Result<(), String> {
    let mut tcp = TcpStream::connect_timeout(&SocketAddr::new(ip, peer.port), Duration::from_secs(5)).map_err(|e| e.to_string())?;
    let (line, cfg) = with(|s| (identity_packet(s), s.server.clone())).ok_or("off")?;
    tcp.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
    let conn = rustls::ServerConnection::new(cfg).map_err(|e| e.to_string())?;
    let (conn, fp) = handshake(conn, &mut tcp)?;
    let _ = tcp.set_read_timeout(Some(Duration::from_millis(150))); // pump polls its send queue between reads
    session(rustls::StreamOwned::new(conn, tcp), ip, peer, fp, run)
}

/// They heard ours and connected: read their identity, then be the TLS client.
fn accept(mut tcp: TcpStream, run: u64) -> Result<(), String> {
    if RUN.load(Ordering::SeqCst) != run {
        return Ok(());
    }
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(5)));
    let line = read_line(&mut tcp)?;
    let peer = serde_json::from_slice::<Value>(&line).ok().and_then(|v| peer_identity(&v)).ok_or("not KDE Connect")?;
    let ip = tcp.peer_addr().map_err(|e| e.to_string())?.ip();
    let cfg = with(|s| s.client.clone()).ok_or("off")?;
    let conn = rustls::ClientConnection::new(cfg, ServerName::IpAddress(ip.into())).map_err(|e| e.to_string())?;
    let (conn, fp) = handshake(conn, &mut tcp)?;
    let _ = tcp.set_read_timeout(Some(Duration::from_millis(150))); // pump polls its send queue between reads
    session(rustls::StreamOwned::new(conn, tcp), ip, peer, fp, run)
}

/// The plaintext identity line, byte by byte so nothing of the TLS that follows is eaten.
fn read_line(r: &mut impl Read) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut b = [0u8; 1];
    while out.len() < 16_384 {
        match r.read(&mut b) {
            Ok(1) if b[0] == b'\n' => return Ok(out),
            Ok(1) => out.push(b[0]),
            _ => return Err("no identity".into()),
        }
    }
    Err("identity too long".into())
}

/// Finish the TLS handshake; returns the peer certificate's fingerprint.
fn handshake<C, S>(mut conn: C, tcp: &mut TcpStream) -> Result<(C, String), String>
where
    C: std::ops::DerefMut<Target = rustls::ConnectionCommon<S>>,
    S: rustls::SideData,
{
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(10)));
    while conn.is_handshaking() {
        conn.complete_io(tcp).map_err(|e| e.to_string())?;
    }
    let fp = conn.peer_certificates().and_then(|c| c.first()).map(|c| fingerprint(c)).ok_or("no certificate")?;
    Ok((conn, fp))
}

fn session<T: Read + Write>(mut tls: T, ip: IpAddr, peer: Peer, fp: String, run: u64) -> Result<(), String> {
    // A paired phone must come back with the certificate it paired with.
    if with(|s| s.paired.get(&peer.id).is_some_and(|p| *p != fp)).unwrap_or(true) {
        return Err("certificate changed".into());
    }
    if peer.version >= 8 {
        let line = with(|s| identity_packet(s)).ok_or("off")?;
        tls.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
        tls.flush().map_err(|e| e.to_string())?;
    }
    let (tx, rx) = mpsc::channel::<String>();
    let id = peer.id.clone();
    let dup = with(|s| {
        if s.conns.contains_key(&id) {
            return true;
        }
        s.conns.insert(id.clone(), Conn { name: peer.name.clone(), fp, out: tx });
        false
    });
    if dup != Some(false) {
        return Ok(()); // already connected the other way round
    }
    publish();
    let r = pump(&mut tls, &id, ip, rx, run);
    with(|s| {
        s.conns.remove(&id);
        s.asked.remove(&id);
    });
    publish();
    r
}

/// Read packets and write queued ones until the phone goes away or we stop.
fn pump<T: Read + Write>(tls: &mut T, id: &str, ip: IpAddr, rx: mpsc::Receiver<String>, run: u64) -> Result<(), String> {
    // ponytail: one thread per phone polling at 150 ms; a phone link is one or two connections
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = vec![0u8; 16_384];
    while RUN.load(Ordering::SeqCst) == run {
        loop {
            match rx.try_recv() {
                Ok(line) => {
                    tls.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
                    tls.flush().map_err(|e| e.to_string())?;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => return Ok(()), // stopped
            }
        }
        match tls.read(&mut chunk) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                while let Some(i) = buf.iter().position(|&b| b == b'\n') {
                    let line: Vec<u8> = buf.drain(..=i).collect();
                    if let Ok(v) = serde_json::from_slice::<Value>(&line) {
                        handle(id, ip, &v);
                    }
                }
                if buf.len() > 8 << 20 {
                    return Err("packet too long".into());
                }
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

fn handle(id: &str, ip: IpAddr, v: &Value) {
    let body = &v["body"];
    let Some((name, paired)) = with(|s| s.conns.get(id).map(|c| (c.name.clone(), s.paired.contains_key(id)))).flatten() else { return };
    let text = |k: &str| body[k].as_str().unwrap_or("").to_string();
    match v["type"].as_str().unwrap_or("") {
        "kdeconnect.identity" => {
            if let Some(p) = peer_identity(v) {
                with(|s| s.conns.get_mut(id).map(|c| c.name = p.name));
                publish();
            }
        }
        "kdeconnect.pair" if body["pair"].as_bool() == Some(true) => {
            // Islet Companion scanned our QR: the token proves it, so pair right away.
            let by_qr = body["islet"].as_str().is_some_and(|t| with(|s| same(t.as_bytes(), s.token.as_bytes())).unwrap_or(false));
            if by_qr && !paired {
                let fp = with(|s| {
                    s.token = new_id(); // one use only
                    s.asked.remove(id);
                    let fp = s.conns.get(id).map(|c| c.fp.clone()).unwrap_or_default();
                    s.paired.insert(id.to_string(), fp.clone());
                    fp
                })
                .unwrap_or_default();
                send(id, pair_packet(true));
                post(Event::Paired { id: id.to_string(), name, fingerprint: fp });
                publish();
            } else if paired {
                send(id, pair_packet(true)); // already paired here: just confirm
            } else if with(|s| s.asked.insert(id.to_string())) == Some(true) {
                post(Event::PairRequest { id: id.to_string(), name });
            }
        }
        "kdeconnect.pair" => {
            with(|s| {
                s.paired.remove(id);
                s.asked.remove(id);
            });
            post(Event::Unpaired { id: id.to_string() });
            publish();
        }
        _ if !paired => {} // everything else needs pairing first
        "kdeconnect.clipboard" => {
            let t = text("content");
            if !t.is_empty() {
                post(Event::Clipboard { name, text: t });
            }
        }
        "kdeconnect.ping" => post(Event::Ping { name }),
        "kdeconnect.notification" => {
            // "silent" = already on the phone when we connected; isCancel = dismissed
            if body["isCancel"].as_bool() == Some(true) || body["silent"].as_bool() == Some(true) {
                return;
            }
            let (title, t) = (text("title"), text("text"));
            if !title.is_empty() || !t.is_empty() {
                post(Event::Notification { app: text("appName"), title, text: t });
            }
        }
        "kdeconnect.share.request" => {
            let shared = body["text"].as_str().or(body["url"].as_str()).map(str::to_string);
            if let Some(t) = shared {
                post(Event::Text { name, text: t });
            } else if let (Some(file), Some(port)) = (body["filename"].as_str(), v["payloadTransferInfo"]["port"].as_u64()) {
                let (file, size) = (file.to_string(), v["payloadSize"].as_u64().unwrap_or(0));
                std::thread::spawn(move || {
                    if let Err(e) = download(ip, port as u16, &file, size, &name) {
                        post(Event::Sent { to: name, error: Some(format!("Couldn't receive {file}: {e}")) });
                    }
                });
            }
        }
        _ => {}
    }
}

/// Always-on clipboard for Islet Companion: Android lets only the app in front read the
/// clipboard, unless the app holds READ_LOGS, which only a PC can grant over USB. Finds adb,
/// grants it, and opens the app so it starts watching. Result arrives as `Event::Notice`.
pub fn grant_always_on() {
    std::thread::spawn(|| {
        let (title, detail) = match adb_grant() {
            Ok(()) => ("Always-on clipboard is on".to_string(), "Every copy on the phone now reaches this PC".to_string()),
            Err(e) => ("Couldn't turn on always-on clipboard".to_string(), e),
        };
        post(Event::Notice(title, detail));
    });
}

fn adb_grant() -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let adb = adb_path().ok_or("Needs Android's adb tool (Android SDK Platform Tools)")?;
    let run = |args: &[&str]| -> Result<String, String> {
        let out = std::process::Command::new(&adb).args(args).creation_flags(0x0800_0000).output().map_err(|e| e.to_string())?; // no console window
        Ok(String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr))
    };
    let devices = run(&["devices"])?;
    if devices.contains("unauthorized") {
        return Err("Tap Allow USB debugging on the phone, then try again".into());
    }
    if !devices.lines().skip(1).any(|l| l.trim_end().ends_with("device")) {
        return Err("Plug the phone in by USB with USB debugging on".into());
    }
    let out = run(&["shell", "pm", "grant", "app.islet.companion", "android.permission.READ_LOGS"])?;
    if out.contains("Unknown package") {
        return Err("Install Islet Companion on the phone first".into());
    }
    if out.to_ascii_lowercase().contains("exception") {
        return Err(out.lines().next().unwrap_or("The phone refused").chars().take(80).collect());
    }
    let _ = run(&["shell", "am", "start", "-n", "app.islet.companion/.MainActivity"]); // starts watching now
    Ok(())
}

/// adb on PATH, or in the usual Android SDK location.
fn adb_path() -> Option<std::path::PathBuf> {
    let exe = "adb.exe";
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .map(|d| d.join(exe))
        .chain(std::env::var_os("LOCALAPPDATA").map(|l| std::path::PathBuf::from(l).join("Android").join("Sdk").join("platform-tools").join(exe)))
        .find(|p| p.is_file())
}

/// Constant-time comparison for the pairing token.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// What the pairing QR encodes: the Play Store page of Islet Companion, with this PC's
/// address, port, certificate fingerprint and the one-time token in the install referrer
/// (`i1_<ip>-<ip>…_<port>_<sha256>_<token>`; up to 3 addresses, best first, the app tries each),
/// so a fresh install pairs on first launch.
pub fn pair_link() -> Option<String> {
    let ips: Vec<String> = crate::share::lan_ips().iter().take(3).map(|ip| ip.to_string()).collect();
    if ips.is_empty() {
        return None;
    }
    let ips = ips.join("-");
    with(|s| format!("https://play.google.com/store/apps/details?id=app.islet.companion&referrer=i1_{ips}_{}_{}_{}", s.port, s.me.fingerprint, s.token))
}

fn send(id: &str, line: String) -> bool {
    with(|s| s.conns.get(id).map(|c| c.out.send(line).is_ok())).flatten().unwrap_or(false)
}

// ---------------- what the UI can do ----------------

/// Answer a pair request from the notch.
pub fn answer_pair(id: &str, accept: bool) {
    let who = with(|s| {
        s.asked.remove(id);
        s.conns.get(id).map(|c| (c.name.clone(), c.fp.clone()))
    })
    .flatten();
    send(id, pair_packet(accept));
    if let (true, Some((name, fp))) = (accept, who) {
        with(|s| s.paired.insert(id.to_string(), fp.clone()));
        post(Event::Paired { id: id.to_string(), name, fingerprint: fp });
        publish();
    }
}

/// Unpair every phone (tells the connected ones).
pub fn unpair_all() {
    let ids: Vec<String> = with(|s| s.paired.drain().map(|(id, _)| id).collect()).unwrap_or_default();
    for id in ids {
        send(&id, pair_packet(false));
    }
    publish();
}

/// The PC clipboard changed: put it on every paired phone.
pub fn clipboard(text: &str) {
    let line = packet("kdeconnect.clipboard", json!({ "content": text }));
    with(|s| {
        if s.last_clip == text {
            return;
        }
        s.last_clip = text.to_string();
        for (id, c) in &s.conns {
            if s.paired.contains_key(id) {
                let _ = c.out.send(line.clone());
            }
        }
    });
}

/// Put text on one phone's clipboard.
pub fn send_text(id: &str, text: &str) {
    let name = with(|s| s.conns.get(id).map(|c| c.name.clone())).flatten().unwrap_or_default();
    let ok = send(id, packet("kdeconnect.clipboard", json!({ "content": text })));
    post(Event::Sent { to: name, error: (!ok).then(|| "The phone isn't connected".to_string()) });
}

/// Send a file; the phone saves it to its Downloads.
pub fn send_file(id: String, path: String) {
    std::thread::spawn(move || {
        let to = with(|s| s.conns.get(&id).map(|c| c.name.clone())).flatten().unwrap_or_default();
        let r = upload(&id, &path);
        post(Event::Sent { to, error: r.err() });
    });
}

fn upload(id: &str, path: &str) -> Result<(), String> {
    let mut f = std::fs::File::open(path).map_err(|_| format!("Can't read {path}"))?;
    let size = f.metadata().map_err(|e| e.to_string())?.len();
    let fp = with(|s| s.paired.get(id).cloned()).flatten().ok_or("That phone isn't paired")?;
    let (listener, port) = PAYLOAD_PORTS.clone().find_map(|p| TcpListener::bind(("0.0.0.0", p)).ok().map(|l| (l, p))).ok_or("No free port")?;
    let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
    let mut line = json!({
        "id": crate::store::now_ms(), "type": "kdeconnect.share.request", "body": { "filename": name },
        "payloadSize": size, "payloadTransferInfo": { "port": port },
    })
    .to_string();
    line.push('\n');
    if !send(id, line) {
        return Err("The phone isn't connected".into());
    }
    let _ = listener.set_nonblocking(true);
    let t0 = Instant::now();
    let mut tcp = loop {
        match listener.accept() {
            Ok((t, _)) => break t,
            Err(_) if t0.elapsed() < Duration::from_secs(30) => std::thread::sleep(Duration::from_millis(40)),
            Err(_) => return Err("The phone didn't take the file".into()),
        }
    };
    let _ = tcp.set_nonblocking(false);
    let cfg = with(|s| s.server.clone()).ok_or("off")?;
    let (conn, peer_fp) = handshake(rustls::ServerConnection::new(cfg).map_err(|e| e.to_string())?, &mut tcp)?;
    if peer_fp != fp {
        return Err("Another device answered".into());
    }
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(30)));
    let mut tls = rustls::StreamOwned::new(conn, tcp);
    // Big chunks: each write becomes full 16 KB TLS records in one socket write, not 8 KB dribbles.
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        tls.write_all(&buf[..n]).map_err(|e| e.to_string())?;
    }
    tls.conn.send_close_notify();
    let _ = tls.flush();
    Ok(())
}

fn download(ip: IpAddr, port: u16, file: &str, size: u64, from: &str) -> Result<(), String> {
    let mut tcp = TcpStream::connect_timeout(&SocketAddr::new(ip, port), Duration::from_secs(10)).map_err(|e| e.to_string())?;
    let cfg = with(|s| s.client.clone()).ok_or("off")?;
    let conn = rustls::ClientConnection::new(cfg, ServerName::IpAddress(ip.into())).map_err(|e| e.to_string())?;
    let (conn, fp) = handshake(conn, &mut tcp)?;
    if !with(|s| s.paired.values().any(|p| *p == fp)).unwrap_or(false) {
        return Err("not from a paired phone".into());
    }
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(30)));
    let dir = crate::share::inbox();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // Never fill the disk: keep 512 MB free.
    if crate::sys::free_space(&dir).is_some_and(|free| size.saturating_add(512 << 20) > free) {
        return Err("not enough free space on this PC".into());
    }
    let dest = crate::share::unique(&dir, &crate::share::safe_name(file));
    let part = std::path::PathBuf::from(format!("{}.part", dest.display()));
    let mut out = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&part).map_err(|e| e.to_string())?);
    let mut tls = rustls::StreamOwned::new(conn, tcp);
    let n = std::io::copy(&mut (&mut tls).take(size), &mut out).unwrap_or(0);
    if out.flush().is_err() {
        let _ = std::fs::remove_file(&part);
        return Err("couldn't write the file".into());
    }
    drop(out);
    if n != size {
        let _ = std::fs::remove_file(&part);
        return Err("the transfer was cut off".into());
    }
    std::fs::rename(&part, &dest).map_err(|e| e.to_string())?;
    crate::share::mark_downloaded(&dest);
    post(Event::Received { name: from.to_string(), path: dest.to_string_lossy().into_owned() });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};

    fn wait_for<T>(mut f: impl FnMut(&Event) -> Option<T>) -> T {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(5) {
            if let Some(t) = SEEN.lock().unwrap().iter().find_map(&mut f) {
                return t;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("event never came; saw {:?}", SEEN.lock().unwrap());
    }

    fn read_packet(r: &mut impl BufRead) -> Value {
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    #[test]
    fn identities_are_checked() {
        let ok = json!({"type":"kdeconnect.identity","body":{"deviceId":"abc_123","deviceName":"Pixel\u{7}","tcpPort":1716,"protocolVersion":8}});
        let p = peer_identity(&ok).unwrap();
        assert_eq!((p.id.as_str(), p.name.as_str(), p.port, p.version), ("abc_123", "Pixel", 1716, 8));
        assert!(peer_identity(&json!({"type":"kdeconnect.identity","body":{"deviceId":"../etc"}})).is_none());
        assert!(peer_identity(&json!({"type":"kdeconnect.ping","body":{}})).is_none());
        assert_eq!(new_id().len(), 32);
    }

    /// A stand-in Android phone against the real thing over loopback: it connects,
    /// pairs (nothing gets through before that), syncs the clipboard both ways,
    /// sends a notification and a file, and receives a file.
    #[test]
    fn phone_pairs_syncs_and_swaps_files() {
        SEEN.lock().unwrap().clear();
        assert!(start_at("Islet test", Vec::new(), "127.0.0.1"));
        let (port, my_id) = with(|s| (s.port, s.id.clone())).unwrap();
        let pid = "phone_0123456789abcdef0123456789ab".to_string();
        let (pcert, pkey) = make_cert(&pid).unwrap();
        let phone = Identity { alias: "Pixel".into(), fingerprint: fingerprint(&pcert), cert: CertificateDer::from(pcert), key: pkey };
        let phone_id = json!({"id":1,"type":"kdeconnect.identity","body":{"deviceId":pid,"deviceName":"Pixel","deviceType":"phone","protocolVersion":8,"incomingCapabilities":[],"outgoingCapabilities":[],"tcpPort":1716}}).to_string() + "\n";

        // the phone heard our broadcast: it connects, says who it is, then is the TLS server
        let mut tcp = TcpStream::connect(("127.0.0.1", port)).unwrap();
        tcp.write_all(phone_id.as_bytes()).unwrap();
        let (conn, islet_fp) = handshake(rustls::ServerConnection::new(server_config(&phone).unwrap()).unwrap(), &mut tcp).unwrap();
        assert_eq!(islet_fp, with(|s| s.me.fingerprint.clone()).unwrap());
        let mut tls = BufReader::new(rustls::StreamOwned::new(conn, tcp));
        let v = read_packet(&mut tls);
        assert_eq!((v["type"].as_str(), v["body"]["deviceId"].as_str()), (Some("kdeconnect.identity"), Some(my_id.as_str())), "v8: identity again inside TLS");
        let say = |tls: &mut BufReader<_>, kind: &str, body: Value| {
            let s: &mut rustls::StreamOwned<rustls::ServerConnection, TcpStream> = tls.get_mut();
            s.write_all(packet(kind, body).as_bytes()).unwrap();
            s.flush().unwrap();
        };

        // before pairing, nothing but pairing gets through
        say(&mut tls, "kdeconnect.clipboard", json!({"content":"too early"}));
        say(&mut tls, "kdeconnect.pair", json!({"pair":true,"timestamp":1}));
        let asked = wait_for(|e| if let Event::PairRequest { id, name } = e { Some((id.clone(), name.clone())) } else { None });
        assert_eq!(asked, (pid.clone(), "Pixel".to_string()));
        assert!(!SEEN.lock().unwrap().iter().any(|e| matches!(e, Event::Clipboard { .. })));
        answer_pair(&pid, true);
        assert_eq!(read_packet(&mut tls)["body"]["pair"], true);
        let fp = wait_for(|e| if let Event::Paired { fingerprint, .. } = e { Some(fingerprint.clone()) } else { None });
        assert_eq!(fp, phone.fingerprint);

        // phone → PC clipboard, notification
        say(&mut tls, "kdeconnect.clipboard", json!({"content":"from phone"}));
        say(&mut tls, "kdeconnect.notification", json!({"id":"1","appName":"Messages","title":"Ana","text":"lunch?","isClearable":true}));
        say(&mut tls, "kdeconnect.notification", json!({"id":"2","appName":"Old","title":"x","silent":true}));
        assert_eq!(wait_for(|e| if let Event::Clipboard { text, .. } = e { Some(text.clone()) } else { None }), "from phone");
        assert_eq!(wait_for(|e| if let Event::Notification { app, title, .. } = e { Some((app.clone(), title.clone())) } else { None }), ("Messages".to_string(), "Ana".to_string()));

        // PC → phone clipboard
        clipboard("from pc");
        let v = read_packet(&mut tls);
        assert_eq!((v["type"].as_str(), v["body"]["content"].as_str()), (Some("kdeconnect.clipboard"), Some("from pc")));

        // a file from the phone: it listens, Islet connects as the TLS client
        let data: Vec<u8> = (0..200_000u32).map(|i| (i % 253) as u8).collect();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let lp = l.local_addr().unwrap().port();
        let mut line = json!({"id":2,"type":"kdeconnect.share.request","body":{"filename":"islet-kde-in.bin"},"payloadSize":data.len(),"payloadTransferInfo":{"port":lp}}).to_string();
        line.push('\n');
        tls.get_mut().write_all(line.as_bytes()).unwrap();
        tls.get_mut().flush().unwrap();
        let (mut t, _) = l.accept().unwrap();
        let (c, _) = handshake(rustls::ServerConnection::new(server_config(&phone).unwrap()).unwrap(), &mut t).unwrap();
        let mut up = rustls::StreamOwned::new(c, t);
        up.write_all(&data).unwrap();
        up.flush().unwrap();
        let path = wait_for(|e| if let Event::Received { path, .. } = e { Some(path.clone()) } else { None });
        assert_eq!(std::fs::read(&path).unwrap(), data);
        let _ = std::fs::remove_file(&path);

        // a file to the phone: Islet listens, the phone connects as the TLS client
        let src = std::env::temp_dir().join("islet-kde-out.bin");
        std::fs::write(&src, &data).unwrap();
        send_file(pid.clone(), src.to_string_lossy().into_owned());
        let v = read_packet(&mut tls);
        assert_eq!((v["type"].as_str(), v["body"]["filename"].as_str(), v["payloadSize"].as_u64()), (Some("kdeconnect.share.request"), Some("islet-kde-out.bin"), Some(data.len() as u64)));
        let up_port = v["payloadTransferInfo"]["port"].as_u64().unwrap() as u16;
        let mut t = TcpStream::connect(("127.0.0.1", up_port)).unwrap();
        let c = rustls::ClientConnection::new(client_config(&phone).unwrap(), ServerName::IpAddress(Ipv4Addr::LOCALHOST.into())).unwrap();
        let (c, _) = handshake(c, &mut t).unwrap();
        let mut got = Vec::new();
        let _ = rustls::StreamOwned::new(c, t).take(data.len() as u64).read_to_end(&mut got);
        assert_eq!(got, data);
        assert_eq!(wait_for(|e| if let Event::Sent { error, .. } = e { Some(error.clone()) } else { None }), None);
        let _ = std::fs::remove_file(&src);

        // Islet Companion: a phone that scanned the QR pairs with the token, no prompt.
        let link = pair_link().expect("link");
        let token = link.rsplit('_').next().unwrap().to_string();
        assert!(link.contains(&format!("_{port}_{}_", islet_fp)), "QR carries port and fingerprint: {link}");
        let cid = "companion_0123456789abcdef0123456".to_string();
        let (ccert, ckey) = make_cert(&cid).unwrap();
        let comp = Identity { alias: "Galaxy".into(), fingerprint: fingerprint(&ccert), cert: CertificateDer::from(ccert), key: ckey };
        let mut tcp = TcpStream::connect(("127.0.0.1", port)).unwrap();
        tcp.write_all((json!({"id":1,"type":"kdeconnect.identity","body":{"deviceId":cid,"deviceName":"Galaxy","deviceType":"phone","protocolVersion":8,"tcpPort":1716}}).to_string() + "\n").as_bytes()).unwrap();
        let (conn, _) = handshake(rustls::ServerConnection::new(server_config(&comp).unwrap()).unwrap(), &mut tcp).unwrap();
        let mut c = BufReader::new(rustls::StreamOwned::new(conn, tcp));
        let _ = read_packet(&mut c); // Islet's identity
        let bad = packet("kdeconnect.pair", json!({"pair":true,"islet":"wrong"}));
        c.get_mut().write_all(bad.as_bytes()).unwrap();
        c.get_mut().flush().unwrap();
        wait_for(|e| if let Event::PairRequest { id, .. } = e { (id == &cid).then_some(()) } else { None }); // wrong token: the user is asked
        let good = packet("kdeconnect.pair", json!({"pair":true,"islet":token}));
        c.get_mut().write_all(good.as_bytes()).unwrap();
        c.get_mut().flush().unwrap();
        assert_eq!(read_packet(&mut c)["body"]["pair"], true);
        let fp = wait_for(|e| if let Event::Paired { id, fingerprint, .. } = e { (id == &cid).then(|| fingerprint.clone()) } else { None });
        assert_eq!(fp, comp.fingerprint);
        assert_ne!(pair_link().unwrap(), link, "the token is used up");
        stop();
    }
}
