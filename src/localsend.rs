//! Nearby sharing with phones through the open LocalSend protocol (v2.2,
//! https://github.com/localsend/protocol). The phone runs the free LocalSend
//! app (Android, iOS); Perch shows up there like any other LocalSend device.
//!
//! - Discovery: JSON announcements on UDP multicast 224.0.0.167:53317, answered
//!   with `POST /api/localsend/v2/register`.
//! - Transfers: HTTPS on TCP 53317. Both sides present self-signed certificates;
//!   a device *is* the SHA-256 of its certificate (its fingerprint).
//! - Receiving: files go to Downloads\Perch and the shelf, text to the clipboard.
//!   Devices you haven't trusted need an Accept in the notch first.
//!
//! Everything runs on worker threads; the UI hears about it through `WM_APP_LS`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};

pub const PORT: u16 = 53317;
const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 167);
const API: &str = "/api/localsend/v2";

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub alias: String,
    pub fingerprint: String,
    pub ip: IpAddr,
    pub port: u16,
    pub https: bool,
    pub model: String,
}

/// What the UI hears.
pub enum Event {
    Devices(Vec<Device>),
    /// An untrusted device wants to send: answer with `decide(id, ..)`.
    Incoming { id: u64, alias: String, fingerprint: String, files: Vec<(String, u64)>, text: Option<String> },
    Text { alias: String, text: String },
    Received { alias: String, path: String },
    Sending { to: String, sent: u64, total: u64 },
    Sent { to: String, error: Option<String> },
}

fn post(e: Event) {
    crate::sys::post(crate::sys::WM_APP_LS, e);
}

// ---------------- identity (certificate = fingerprint) ----------------

pub struct Identity {
    pub alias: String,
    pub fingerprint: String,
    pub(crate) cert: CertificateDer<'static>,
    pub(crate) key: Vec<u8>,
}

/// Load the saved certificate (key DPAPI-encrypted) or create one.
fn identity(alias: &str) -> Option<Identity> {
    #[cfg(not(test))]
    let path = crate::store::data_dir()?.join("localsend.json");
    #[cfg(test)]
    let path = std::env::temp_dir().join("perch-localsend-test").join("localsend.json");
    let saved = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
    let loaded = saved.and_then(|v| Some((hex_decode(v["cert"].as_str()?)?, hex_decode(&crate::sys::unprotect(v["key"].as_str()?)?)?)));
    let (cert, key) = match loaded {
        Some(pair) => pair,
        None => {
            let ck = rcgen::generate_simple_self_signed(vec!["localsend".to_string()]).ok()?;
            let (cert, key) = (ck.cert.der().to_vec(), ck.signing_key.serialize_der());
            let _ = std::fs::create_dir_all(path.parent()?);
            let doc = serde_json::json!({ "cert": hex(&cert), "key": crate::sys::protect(&hex(&key)) });
            let _ = std::fs::write(&path, doc.to_string());
            (cert, key)
        }
    };
    Some(Identity { alias: alias.to_string(), fingerprint: fingerprint(&cert), cert: CertificateDer::from(cert), key })
}

pub fn fingerprint(der: &[u8]) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, der).as_ref())
}

pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub(crate) fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 || !s.is_ascii() {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

fn info_json(me: &Identity, port: u16, announce: Option<bool>) -> serde_json::Value {
    let mut v = serde_json::json!({
        "alias": me.alias, "version": "2.1", "deviceModel": "Windows", "deviceType": "desktop",
        "fingerprint": me.fingerprint, "port": port, "protocol": "https", "download": false
    });
    if let Some(a) = announce {
        v["announce"] = a.into();
    }
    v
}

// ---------------- TLS: self-signed both ways, identity = fingerprint ----------------

/// Accepts any certificate: trust comes from comparing fingerprints, as LocalSend does.
#[derive(Debug)]
struct AnyCert(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AnyCert {
    fn verify_server_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

impl rustls::server::danger::ClientCertVerifier for AnyCert {
    fn offer_client_auth(&self) -> bool {
        true
    }
    fn client_auth_mandatory(&self) -> bool {
        false
    }
    fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] {
        &[]
    }
    fn verify_client_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: UnixTime) -> Result<rustls::server::danger::ClientCertVerified, rustls::Error> {
        Ok(rustls::server::danger::ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn key(me: &Identity) -> PrivateKeyDer<'static> {
    PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(me.key.clone()))
}

pub(crate) fn server_config(me: &Identity) -> Option<Arc<rustls::ServerConfig>> {
    let p = provider();
    let cfg = rustls::ServerConfig::builder_with_provider(p.clone())
        .with_safe_default_protocol_versions()
        .ok()?
        .with_client_cert_verifier(Arc::new(AnyCert(p)))
        .with_single_cert(vec![me.cert.clone()], key(me))
        .ok()?;
    Some(Arc::new(cfg))
}

pub(crate) fn client_config(me: &Identity) -> Option<Arc<rustls::ClientConfig>> {
    let p = provider();
    let cfg = rustls::ClientConfig::builder_with_provider(p.clone())
        .with_safe_default_protocol_versions()
        .ok()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyCert(p)))
        .with_client_auth_cert(vec![me.cert.clone()], key(me))
        .ok()?;
    Some(Arc::new(cfg))
}

// ---------------- shared state ----------------

type Session = (String, String, HashMap<String, (String, u64, Option<String>, String)>);

struct State {
    me: Identity,
    server: Arc<rustls::ServerConfig>,
    client: Arc<rustls::ClientConfig>,
    port: u16,
    devices: Vec<Device>,
    trusted: Vec<String>,
    /// Pending Accept/Decline answers, by request id.
    asks: HashMap<u64, mpsc::Sender<(bool, bool)>>,
    /// The one incoming session: id, sender, file id → (name, size, sha256, token).
    session: Option<Session>,
    /// When the session was accepted; cleared once its first upload starts. A sender that never
    /// uploads would otherwise hold the one session slot (409 for everyone) until restart.
    session_at: Option<std::time::Instant>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static RUN: AtomicU64 = AtomicU64::new(0);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static BUSY_SENDING: AtomicBool = AtomicBool::new(false);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.lock().ok()?.as_mut().map(f)
}

fn token() -> String {
    crate::share::new_key()[..24].to_string()
}

/// Turn nearby sharing on. `trusted` = fingerprints that skip the Accept prompt.
pub fn start(alias: &str, trusted: Vec<String>) -> bool {
    start_at(alias, trusted, "0.0.0.0")
}

fn start_at(alias: &str, trusted: Vec<String>, host: &str) -> bool {
    stop();
    let run = RUN.fetch_add(1, Ordering::SeqCst) + 1;
    let Some(me) = identity(alias) else { return false };
    let (Some(server), Some(client)) = (server_config(&me), client_config(&me)) else { return false };
    // TCP first: its port is what we announce (53317, or the next free one).
    let Some((listener, port)) = (PORT..PORT + 8).find_map(|p| TcpListener::bind((host, p)).ok().map(|l| (l, p))) else { return false };
    if let Ok(mut s) = STATE.lock() {
        *s = Some(State { me, server, client, port, devices: Vec::new(), trusted, asks: HashMap::new(), session: None, session_at: None });
    }
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            if RUN.load(Ordering::SeqCst) != run {
                break;
            }
            if let Ok(c) = conn {
                static LIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
                crate::share::serve_capped(&LIVE, move || {
                    let _ = serve(c);
                });
            }
        }
    });
    // Multicast: hear announcements (best effort: another LocalSend on this PC may own the port).
    if host == "0.0.0.0" {
        if let Ok(sock) = UdpSocket::bind(("0.0.0.0", PORT)) {
            let _ = sock.join_multicast_v4(&GROUP, &Ipv4Addr::UNSPECIFIED);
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
        *s = None;
    }
    if let Some(p) = port {
        std::thread::spawn(move || {
            let _ = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, p)), Duration::from_millis(300));
        });
    }
}

pub fn set_trusted(t: Vec<String>) {
    with(|s| s.trusted = t);
}

/// Shout "here I am" so phones with LocalSend open add Perch (and answer back).
pub fn announce() {
    let Some(msg) = with(|s| info_json(&s.me, s.port, Some(true)).to_string()) else { return };
    if let Ok(sock) = UdpSocket::bind(("0.0.0.0", 0)) {
        let _ = sock.set_multicast_ttl_v4(4);
        let _ = sock.send_to(msg.as_bytes(), (GROUP, PORT));
    }
}

fn listen_udp(sock: UdpSocket, run: u64) {
    let mut buf = vec![0u8; 8192];
    while RUN.load(Ordering::SeqCst) == run {
        let Ok((n, from)) = sock.recv_from(&mut buf) else { continue };
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(&buf[..n]) else { continue };
        let Some(dev) = device_from(&v, from.ip()) else { continue };
        if with(|s| dev.fingerprint == s.me.fingerprint).unwrap_or(true) {
            continue; // ourselves
        }
        add_device(dev.clone());
        if v["announce"].as_bool().unwrap_or(false) {
            // Answer over HTTPS so they learn about us too (UDP reply as fallback).
            std::thread::spawn(move || {
                let body = with(|s| info_json(&s.me, s.port, None).to_string()).unwrap_or_default();
                if request(&dev, "POST", &format!("{API}/register"), body.as_bytes()).is_err() {
                    if let Some(msg) = with(|s| info_json(&s.me, s.port, Some(false)).to_string()) {
                        if let Ok(s) = UdpSocket::bind(("0.0.0.0", 0)) {
                            let _ = s.send_to(msg.as_bytes(), (GROUP, PORT));
                        }
                    }
                }
            });
        }
    }
}

pub fn device_from(v: &serde_json::Value, ip: IpAddr) -> Option<Device> {
    Some(Device {
        alias: v["alias"].as_str()?.chars().take(40).collect(),
        fingerprint: v["fingerprint"].as_str()?.to_ascii_lowercase(),
        ip,
        port: v["port"].as_u64().unwrap_or(PORT as u64) as u16,
        https: v["protocol"].as_str() != Some("http"),
        model: v["deviceModel"].as_str().unwrap_or("").to_string(),
    })
}

fn add_device(d: Device) {
    let list = with(|s| {
        s.devices.retain(|x| x.fingerprint != d.fingerprint);
        s.devices.insert(0, d);
        s.devices.truncate(12);
        s.devices.clone()
    });
    if let Some(l) = list {
        post(Event::Devices(l));
    }
}

/// The UI's answer to an `Incoming` prompt: accept?, always trust this device?
pub fn decide(id: u64, accept: bool, always: bool) {
    if let Some(tx) = with(|s| s.asks.remove(&id)).flatten() {
        let _ = tx.send((accept, always));
    }
}

// ---------------- server ----------------

struct Req {
    method: String,
    path: String,
    query: String,
    len: u64,
}

fn read_req(r: &mut impl BufRead) -> Option<Req> {
    let line = crate::share::read_line_capped(r, 8192)?;
    let mut it = line.split_whitespace();
    let (method, target) = (it.next()?.to_string(), it.next()?.to_string());
    let (path, query) = target.split_once('?').map_or((target.clone(), String::new()), |(p, q)| (p.to_string(), q.to_string()));
    let mut len = 0;
    for _ in 0..64 {
        let h = crate::share::read_line_capped(r, 8192)?;
        if h.is_empty() {
            return None;
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((n, v)) = h.split_once(':') {
            if n.trim().eq_ignore_ascii_case("content-length") {
                len = v.trim().parse().ok()?;
            }
        }
    }
    Some(Req { method, path, query, len })
}

fn param(q: &str, name: &str) -> Option<String> {
    q.split('&').find_map(|kv| kv.split_once('=').filter(|(k, _)| *k == name).map(|(_, v)| v.to_string()))
}

fn reply(w: &mut impl Write, status: &str, body: &str) -> std::io::Result<()> {
    write!(w, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())?;
    w.flush()
}

fn serve(tcp: TcpStream) -> std::io::Result<()> {
    tcp.set_read_timeout(Some(Duration::from_secs(120)))?;
    tcp.set_write_timeout(Some(Duration::from_secs(60)))?;
    let peer = tcp.peer_addr()?.ip();
    let Some(cfg) = with(|s| s.server.clone()) else { return Ok(()) };
    let conn = rustls::ServerConnection::new(cfg).map_err(std::io::Error::other)?;
    let mut tls = rustls::StreamOwned::new(conn, tcp);
    let (req, body, cert_fp) = {
        let mut r = BufReader::with_capacity(64 * 1024, &mut tls);
        let Some(req) = read_req(&mut r) else { return Ok(()) };
        let mut body = Vec::new();
        let upload_path = format!("{API}/upload");
        if req.path == upload_path {
            // In HTTPS mode the sender is whoever owns the client certificate.
            let fp = r.get_ref().conn.peer_certificates().and_then(|c| c.first()).map(|c| fingerprint(c));
            let result = upload(&req, &mut r);
            drop(r);
            let _ = fp;
            return match result {
                Ok(()) => reply(&mut tls, "200 OK", "{}"),
                Err(code) => reply(&mut tls, code, "{}"),
            };
        }
        if req.len > 4 << 20 {
            drop(r);
            return reply(&mut tls, "413 Payload Too Large", "{}");
        }
        r.by_ref().take(req.len).read_to_end(&mut body)?;
        let fp = r.get_ref().conn.peer_certificates().and_then(|c| c.first()).map(|c| fingerprint(c));
        (req, body, fp)
    };
    match (req.method.as_str(), req.path.strip_prefix(API).unwrap_or("")) {
        ("POST", "/register") => {
            let v: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
            if let Some(mut d) = device_from(&v, peer) {
                if let Some(fp) = &cert_fp {
                    d.fingerprint = fp.clone();
                }
                add_device(d);
            }
            let me = with(|s| info_json(&s.me, s.port, None).to_string()).unwrap_or_default();
            reply(&mut tls, "200 OK", &me)
        }
        ("GET", "/info") => {
            let me = with(|s| info_json(&s.me, s.port, None).to_string()).unwrap_or_default();
            reply(&mut tls, "200 OK", &me)
        }
        ("POST", "/prepare-upload") => {
            let v: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
            let (code, out) = prepare(&v, peer, cert_fp);
            reply(&mut tls, code, &out)
        }
        ("POST", "/cancel") => {
            // Only the sender of the session (who knows its id) may cancel it.
            let sid = param(&req.query, "sessionId");
            with(|s| {
                if sid.is_some() && s.session.as_ref().map(|x| &x.0) == sid.as_ref() {
                    s.session = None;
                }
            });
            reply(&mut tls, "200 OK", "{}")
        }
        _ => reply(&mut tls, "404 Not Found", "{}"),
    }
}

/// A message is a text/plain "file" whose content rides in `preview`.
fn is_message(f: &serde_json::Value) -> bool {
    f["fileType"].as_str().is_some_and(|t| t.starts_with("text/")) && f["preview"].is_string()
}

/// Files and messages offered by a sender. Returns (status, json).
fn prepare(v: &serde_json::Value, peer: IpAddr, cert_fp: Option<String>) -> (&'static str, String) {
    let info = &v["info"];
    let alias = info["alias"].as_str().unwrap_or("A phone").chars().take(40).collect::<String>();
    // Only a TLS client certificate proves who the sender is. The body's fingerprint is public
    // (multicast, /info), so it names the device but never earns trust: anyone on the LAN could
    // claim a trusted phone's fingerprint and skip the Accept prompt.
    let proven = cert_fp.is_some();
    let fp = cert_fp.or_else(|| info["fingerprint"].as_str().map(|s| s.to_ascii_lowercase())).unwrap_or_default();
    if let Some(d) = device_from(info, peer) {
        add_device(Device { fingerprint: fp.clone(), ..d });
    }
    let Some(files) = v["files"].as_object() else { return ("400 Bad Request", "{}".into()) };
    let busy = with(|s| {
        if s.session_at.is_some_and(|t| t.elapsed() > Duration::from_secs(120)) {
            s.session = None; // accepted but never started: free the slot
            s.session_at = None;
        }
        s.session.is_some()
    });
    if busy.unwrap_or(true) {
        return ("409 Conflict", "{}".into());
    }
    let texts: Vec<String> = files.values().filter(|f| is_message(f)).filter_map(|f| f["preview"].as_str().map(str::to_string)).collect();
    let real: Vec<(String, String, u64, Option<String>)> = files
        .values()
        .filter(|f| !is_message(f))
        .filter_map(|f| Some((f["id"].as_str()?.to_string(), crate::share::safe_name(f["fileName"].as_str()?), f["size"].as_u64().unwrap_or(0), f["sha256"].as_str().map(|s| s.to_ascii_lowercase()))))
        .collect();
    // Ask unless this device is trusted.
    let trusted = proven && with(|s| s.trusted.iter().any(|t| *t == fp)).unwrap_or(false);
    if !trusted {
        let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        // One Accept prompt at a time: a LAN host can't stack up prompts (and threads waiting on them).
        let free = with(|s| s.asks.is_empty() && s.asks.insert(id, tx).is_none()).unwrap_or(false);
        if !free {
            return ("409 Conflict", "{}".into());
        }
        post(Event::Incoming { id, alias: alias.clone(), fingerprint: fp.clone(), files: real.iter().map(|f| (f.1.clone(), f.2)).collect(), text: texts.first().cloned() });
        match rx.recv_timeout(Duration::from_secs(60)) {
            Ok((true, always)) => {
                if always && proven {
                    with(|s| {
                        if !s.trusted.contains(&fp) {
                            s.trusted.push(fp.clone());
                        }
                    });
                }
            }
            _ => {
                with(|s| s.asks.remove(&id));
                return ("403 Forbidden", "{}".into());
            }
        }
    }
    for t in texts {
        post(Event::Text { alias: alias.clone(), text: t });
    }
    if real.is_empty() {
        return ("204 No Content", String::new());
    }
    let sid = token();
    let mut map = HashMap::new();
    let mut tokens = serde_json::Map::new();
    for (id, name, size, sha) in real {
        let tok = token();
        tokens.insert(id.clone(), tok.clone().into());
        map.insert(id, (name, size, sha, tok));
    }
    with(|s| {
        s.session = Some((sid.clone(), alias, map));
        s.session_at = Some(std::time::Instant::now());
    });
    ("200 OK", serde_json::json!({ "sessionId": sid, "files": tokens }).to_string())
}

/// Stream one accepted file to Downloads\Perch, checking size and SHA-256.
fn upload(req: &Req, r: &mut impl Read) -> Result<(), &'static str> {
    let bad = "400 Bad Request";
    let (sid, fid, tok) = (param(&req.query, "sessionId").ok_or(bad)?, param(&req.query, "fileId").ok_or(bad)?, param(&req.query, "token").ok_or(bad)?);
    let (alias, name, size, sha) = with(|s| {
        let (id, alias, files) = s.session.as_ref()?;
        let (name, size, sha, t) = files.get(&fid)?;
        let ok = (id == &sid && t == &tok).then(|| (alias.clone(), name.clone(), *size, sha.clone()));
        if ok.is_some() {
            s.session_at = None; // started: no longer subject to the idle expiry
        }
        ok
    })
    .flatten()
    .ok_or("403 Forbidden")?;
    let fail = "500 Internal Server Error";
    let dir = crate::share::inbox();
    std::fs::create_dir_all(&dir).map_err(|_| fail)?;
    #[cfg(not(test))]
    if crate::sys::free_space(&dir).is_some_and(|free| req.len.saturating_add(512 << 20) > free) {
        return Err("507 Insufficient Storage"); // never fill the disk
    }
    let (dest, part, mut f) = crate::share::reserve(&dir, &name).map_err(|_| fail)?;
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 64 * 1024];
    let mut got = 0u64;
    let mut src = r.take(req.len);
    loop {
        let n = src.read(&mut buf).map_err(|_| fail)?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
        f.write_all(&buf[..n]).map_err(|_| fail)?;
        got += n as u64;
    }
    drop(f);
    let ok_size = got == req.len && (size == 0 || got == size);
    let ok_hash = sha.as_ref().is_none_or(|h| *h == hex(ctx.finish().as_ref()));
    if !ok_size || !ok_hash {
        let _ = std::fs::remove_file(&part);
        return Err(if ok_size { "422 Unprocessable Entity" } else { bad });
    }
    std::fs::rename(&part, &dest).map_err(|_| fail)?;
    crate::share::mark_downloaded(&dest);
    // The session ends once every file has arrived.
    with(|s| {
        if let Some((_, _, files)) = s.session.as_mut() {
            files.remove(&fid);
            if files.is_empty() {
                s.session = None;
            }
        }
    });
    post(Event::Received { alias, path: dest.to_string_lossy().into_owned() });
    Ok(())
}

// ---------------- client ----------------

fn request(dev: &Device, method: &str, path: &str, body: &[u8]) -> Result<(u16, Vec<u8>), String> {
    let mut src = body;
    request_stream(dev, method, path, body.len() as u64, &mut src, &mut |_| {})
}

/// One HTTPS request to a device, pinned to its announced certificate; `progress` gets body bytes sent.
fn request_stream(dev: &Device, method: &str, path: &str, len: u64, body: &mut dyn Read, progress: &mut dyn FnMut(u64)) -> Result<(u16, Vec<u8>), String> {
    if !dev.https {
        return Err(format!("{} has LocalSend encryption turned off; turn it on to share with {}", dev.alias, crate::APP_NAME));
    }
    let tcp = TcpStream::connect_timeout(&SocketAddr::new(dev.ip, dev.port), Duration::from_secs(4)).map_err(|_| format!("{} isn't reachable", dev.alias))?;
    // The phone may wait for its user to tap Accept.
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(90)));
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(60)));
    let cfg = with(|s| s.client.clone()).ok_or("Nearby sharing is off")?;
    let conn = rustls::ClientConnection::new(cfg, ServerName::IpAddress(dev.ip.into())).map_err(|e| e.to_string())?;
    let mut tls = rustls::StreamOwned::new(conn, tcp);
    write!(tls, "{method} {path} HTTP/1.1\r\nHost: {}:{}\r\nContent-Type: application/json\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n", dev.ip, dev.port).map_err(|e| e.to_string())?;
    // The certificate must be the one the device announced.
    let fp = tls.conn.peer_certificates().and_then(|c| c.first()).map(|c| fingerprint(c));
    if fp.as_deref() != Some(dev.fingerprint.as_str()) {
        return Err(format!("{} presented a different certificate", dev.alias));
    }
    let mut buf = vec![0u8; 64 * 1024];
    let mut sent = 0u64;
    loop {
        let n = body.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        tls.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        sent += n as u64;
        progress(sent);
    }
    tls.flush().map_err(|e| e.to_string())?;
    let mut r = BufReader::new(tls);
    let line = crate::share::read_line_capped(&mut r, 8192).ok_or("Bad response")?;
    let status: u16 = line.split_whitespace().nth(1).and_then(|s| s.parse().ok()).ok_or("Bad response")?;
    let mut clen: Option<u64> = None;
    for _ in 0..64 {
        let h = crate::share::read_line_capped(&mut r, 8192).ok_or("Bad response")?;
        if h.trim_end().is_empty() {
            break;
        }
        if let Some((n, v)) = h.split_once(':') {
            if n.trim().eq_ignore_ascii_case("content-length") {
                clen = v.trim().parse().ok();
            }
        }
    }
    let mut out = Vec::new();
    match clen {
        // Replies are small JSON: never buffer more than 4 MB whatever the peer claims.
        Some(n) => {
            r.take(n.min(4 << 20)).read_to_end(&mut out).map_err(|e| e.to_string())?;
        }
        None => {
            let _ = r.take(4 << 20).read_to_end(&mut out);
        }
    }
    Ok((status, out))
}

/// What to send: files on disk or a text message.
pub enum Payload {
    Files(Vec<String>),
    Text(String),
}

/// Send to a device on a worker thread; progress comes back as events.
pub fn send(dev: Device, what: Payload) {
    if BUSY_SENDING.swap(true, Ordering::SeqCst) {
        post(Event::Sent { to: dev.alias, error: Some("Already sending — try again in a moment".into()) });
        return;
    }
    std::thread::spawn(move || {
        let r = send_now(&dev, what);
        BUSY_SENDING.store(false, Ordering::SeqCst);
        post(Event::Sent { to: dev.alias.clone(), error: r.err() });
    });
}

pub(crate) fn mime(name: &str) -> &'static str {
    let e = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match e.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

fn send_now(dev: &Device, what: Payload) -> Result<(), String> {
    let info = with(|s| info_json(&s.me, s.port, None)).ok_or("Nearby sharing is off")?;
    let mut files = serde_json::Map::new();
    let mut paths: Vec<(String, String, u64)> = Vec::new(); // (id, path, size)
    match &what {
        Payload::Text(t) => {
            let id = token();
            files.insert(id.clone(), serde_json::json!({ "id": id, "fileName": format!("{id}.txt"), "size": t.len(), "fileType": "text/plain", "preview": t }));
        }
        Payload::Files(list) => {
            for p in list {
                let meta = std::fs::metadata(p).map_err(|_| format!("Can't read {p}"))?;
                if !meta.is_file() {
                    continue; // folders aren't part of the protocol
                }
                let name = std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
                let id = token();
                files.insert(id.clone(), serde_json::json!({ "id": id, "fileName": name, "size": meta.len(), "fileType": mime(&name) }));
                paths.push((id, p.clone(), meta.len()));
            }
            if paths.is_empty() {
                return Err("Nothing to send (folders can't be sent)".into());
            }
        }
    }
    let body = serde_json::json!({ "info": info, "files": files }).to_string();
    let (status, out) = request(dev, "POST", &format!("{API}/prepare-upload"), body.as_bytes())?;
    match status {
        200 => {}
        204 => return Ok(()), // message delivered, nothing to upload
        401 => return Err(format!("{} needs a PIN — turn it off in LocalSend to receive from {}", dev.alias, crate::APP_NAME)),
        403 => return Err(format!("{} declined", dev.alias)),
        409 => return Err(format!("{} is busy with another transfer", dev.alias)),
        s => return Err(format!("{} answered {s}", dev.alias)),
    }
    let v: serde_json::Value = serde_json::from_slice(&out).map_err(|_| "Bad answer from the phone")?;
    let sid = v["sessionId"].as_str().ok_or("Bad answer from the phone")?.to_string();
    if let Payload::Text(t) = &what {
        // The phone asked for the text as a file after all.
        if let Some((id, tok)) = v["files"].as_object().and_then(|m| m.iter().next()).and_then(|(k, t)| Some((k.clone(), t.as_str()?.to_string()))) {
            request(dev, "POST", &format!("{API}/upload?sessionId={sid}&fileId={id}&token={tok}"), t.as_bytes())?;
        }
        return Ok(());
    }
    let total: u64 = paths.iter().map(|p| p.2).sum();
    let mut done = 0u64;
    for (id, path, size) in &paths {
        let Some(tok) = v["files"][id].as_str() else { continue }; // skipped by the phone
        let mut f = std::fs::File::open(path).map_err(|_| format!("Can't read {path}"))?;
        let mut last = std::time::Instant::now() - Duration::from_secs(1);
        let base = done;
        let (st, _) = request_stream(dev, "POST", &format!("{API}/upload?sessionId={sid}&fileId={id}&token={tok}"), *size, &mut f, &mut |n| {
            if last.elapsed() > Duration::from_millis(120) {
                last = std::time::Instant::now();
                post(Event::Sending { to: dev.alias.clone(), sent: base + n, total });
            }
        })?;
        if st != 200 {
            return Err(format!("{} stopped the transfer ({st})", dev.alias));
        }
        done += size;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_parse_from_announcements() {
        let v = serde_json::json!({"alias":"Pixel 8","version":"2.0","deviceModel":"Google","deviceType":"mobile","fingerprint":"ABCD","port":53317,"protocol":"https","announce":true});
        let d = device_from(&v, "192.168.1.6".parse().unwrap()).unwrap();
        assert_eq!((d.alias.as_str(), d.fingerprint.as_str(), d.port, d.https), ("Pixel 8", "abcd", 53317, true));
        assert!(device_from(&serde_json::json!({"alias":"x"}), "1.2.3.4".parse().unwrap()).is_none());
    }

    /// The real HTTPS server and client against each other over loopback: a text
    /// message, then a 300 KB file with its checksum checked on arrival.
    #[test]
    fn loopback_send_and_receive() {
        let _ = std::fs::remove_file(crate::share::inbox().join("perch-ls-src.bin"));
        assert!(start_at("Perch test", Vec::new(), "127.0.0.1"));
        let (port, fp) = with(|s| (s.port, s.me.fingerprint.clone())).unwrap();
        set_trusted(vec![fp.clone()]); // skip the Accept prompt for this test
        let me = Device { alias: "Perch test".into(), fingerprint: fp, ip: "127.0.0.1".parse().unwrap(), port, https: true, model: String::new() };
        // text: delivered in prepare-upload, nothing to upload
        assert_eq!(send_now(&me, Payload::Text("hello phone".into())), Ok(()));
        // a file
        let src = std::env::temp_dir().join("perch-ls-src.bin");
        let data: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&src, &data).unwrap();
        assert_eq!(send_now(&me, Payload::Files(vec![src.to_string_lossy().into_owned()])), Ok(()));
        let got = std::fs::read(crate::share::inbox().join("perch-ls-src.bin")).expect("file arrived");
        assert_eq!(got, data);
        // a device whose certificate doesn't match what it announced is refused
        let liar = Device { fingerprint: "00".repeat(32), ..me.clone() };
        assert!(send_now(&liar, Payload::Text("x".into())).unwrap_err().contains("different certificate"));
        // A body that only *claims* the trusted fingerprint (no client certificate) earns no trust:
        // it must go to the Accept prompt, here already held by a pending one, so 409.
        let (tx, _rx) = mpsc::channel();
        with(|s| s.asks.insert(u64::MAX, tx));
        let spoof = serde_json::json!({ "info": { "alias": "Spoof", "fingerprint": me.fingerprint }, "files": { "t": { "id": "t", "fileName": "t.txt", "fileType": "text/plain", "size": 1, "preview": "pwned" } } });
        assert_eq!(prepare(&spoof, me.ip, None).0, "409 Conflict", "a claimed fingerprint skips no prompt");
        with(|s| s.asks.remove(&u64::MAX));
        stop();
        let _ = std::fs::remove_file(&src);
        let _ = std::fs::remove_file(crate::share::inbox().join("perch-ls-src.bin"));
    }

    #[test]
    fn hex_round_trip() {
        assert_eq!(hex_decode(&hex(&[0, 255, 16])), Some(vec![0, 255, 16]));
        assert_eq!(hex_decode("abc"), None);
        assert_eq!(hex_decode("éé"), None, "non-ASCII never panics");
        assert_eq!(fingerprint(b"x").len(), 64);
        assert!(is_message(&serde_json::json!({"fileType":"text/plain","preview":"hi"})));
        assert!(!is_message(&serde_json::json!({"fileType":"image/png"})));
    }
}
