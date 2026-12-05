//! Quick Share (Google's Nearby Share protocol): Android phones send to Islet from
//! their own share sheet and receive from it, with no app. Protocol notes: NearDrop's
//! PROTOCOL.md (github.com/grishka/NearDrop).
//!
//! - Visible: this PC is advertised over mDNS (Windows' own responder) and listens on TCP.
//! - Every incoming transfer needs an Accept in the notch, with the 4-digit code the
//!   phone shows. There is no "always accept": senders have no stable identity we can
//!   verify (that needs Google's account servers), and names are trivially spoofed.
//! - Sending: phones whose Quick Share is visible to everyone show up while browsing.
//!
//! Worker threads only; the UI hears about it through `WM_APP_QS`.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic))]

mod ble;
mod mdns;
mod secure;
mod session;
mod wire;

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

pub use session::What;

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    /// Every address it was seen at (a phone can be on Wi-Fi and a USB tether or hotspot),
    /// home/office LAN ranges first: sending tries them in order.
    pub addrs: Vec<SocketAddr>,
}

impl Device {
    fn add(&mut self, a: SocketAddr) {
        if !self.addrs.contains(&a) {
            self.addrs.push(a);
            self.addrs.sort_by_key(|a| match a.ip() {
                IpAddr::V4(v) => crate::share::lan_rank(&v),
                IpAddr::V6(_) => 5,
            });
        }
    }
}

/// What the UI hears.
pub enum Event {
    /// Phones visible for sending (while browsing).
    Devices(Vec<Device>),
    /// A phone wants to send: answer with `decide(id, ..)`. `pin` matches the phone's screen.
    Incoming { id: u64, from: String, pin: String, files: Vec<(String, u64)>, texts: Vec<String> },
    /// Sending: the phone shows this code too; it's waiting for its user to accept.
    Pin { to: String, pin: String },
    Progress { id: u64, peer: String, out: bool, done: u64, total: u64 },
    Received { from: String, path: String },
    Text { from: String, text: String },
    /// A transfer ended (successfully when `error` is None). Ends its prompt or progress.
    Done { id: u64, peer: String, out: bool, error: Option<String> },
}

fn post(e: Event) {
    crate::sys::post(crate::sys::WM_APP_QS, e);
}

/// `ISLET_QS_TRACE=1`: one line per connection step in %APPDATA%\Islet\qs.log (debugging with real phones).
pub fn trace(what: &str) {
    #[cfg(test)]
    eprintln!("qs: {what}");
    if std::env::var_os("ISLET_QS_TRACE").is_none() {
        return;
    }
    let Some(dir) = std::env::var_os("APPDATA").map(|d| std::path::PathBuf::from(d).join("Islet")) else { return };
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("qs.log")) {
        let _ = writeln!(f, "{} {what}", crate::store::now_ms());
    }
}

/// At most this many phones connected to us at once, and this many new connections per minute per address.
const MAX_CONNS: usize = 4;
const PER_MINUTE: usize = 8;

struct Job {
    id: u64,
    dev: Device,
    what: What,
}

struct State {
    me: session::Me,
    port: u16,
    advert: Option<mdns::Advert>,
    /// While looking for phones: the mDNS browse and the BLE beacon that wakes them.
    browse: Option<(mdns::Browse, Option<ble::Beacon>)>,
    devices: Vec<Device>,
    /// Running transfers, to answer or cancel them.
    handles: HashMap<u64, session::Handle>,
    conns: usize,
    recent: VecDeque<(IpAddr, Instant)>,
    jobs: mpsc::Sender<Job>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static RUN: AtomicU64 = AtomicU64::new(0);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
/// Set while visibility is wanted but withheld because Windows calls this network Public.
static HIDDEN_PUBLIC: AtomicBool = AtomicBool::new(false);

/// Hidden only because the network is Public (Settings explains it and offers the override)?
pub fn hidden_by_public() -> bool {
    HIDDEN_PUBLIC.load(Ordering::SeqCst)
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.lock().ok()?.as_mut().map(f)
}

/// Turn Quick Share on: listen, and advertise if `visible`.
pub fn start(name: &str, visible: bool, public_ok: bool) -> bool {
    start_at(name, visible, public_ok, "0.0.0.0")
}

fn start_at(name: &str, visible: bool, public_ok: bool, host: &str) -> bool {
    stop();
    let run = RUN.fetch_add(1, Ordering::SeqCst) + 1;
    let Ok(listener) = TcpListener::bind((host, 0)) else { return false };
    let Ok(port) = listener.local_addr().map(|a| a.port()) else { return false };
    let (jobs, queue) = mpsc::channel::<Job>();
    let id = mdns::endpoint_id();
    let me = session::Me { id, info: mdns::endpoint_info(name, mdns::LAPTOP), name: name.to_string() };
    if let Ok(mut s) = STATE.lock() {
        *s = Some(State { me, port, advert: None, browse: None, devices: Vec::new(), handles: HashMap::new(), conns: 0, recent: VecDeque::new(), jobs });
    }
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            if RUN.load(Ordering::SeqCst) != run {
                break;
            }
            if let Ok(c) = conn {
                accept(c);
            }
        }
    });
    // One sender at a time; the queue is the order transfers were asked for.
    std::thread::spawn(move || {
        for job in queue {
            send_now(job);
        }
    });
    trace(&format!("start port={port} visible={visible}"));
    set_visible(visible, public_ok);
    true
}

pub fn stop() {
    RUN.fetch_add(1, Ordering::SeqCst);
    let port = with(|s| s.port);
    let old = STATE.lock().ok().and_then(|mut s| s.take());
    if let Some(s) = old {
        for h in s.handles.values() {
            h.cancel();
        }
        drop(s); // withdraws the advert, stops browsing, ends the send queue
    }
    if let Some(p) = port {
        // wake the accept loop so it sees the new run and exits
        std::thread::spawn(move || {
            let _ = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, p)), Duration::from_millis(300));
        });
    }
}

/// Is the network carrying `ip` set to Public in Windows (café, airport)? Unknown counts as not.
fn on_public_network(ip: Ipv4Addr) -> bool {
    use windows::Networking::Connectivity::NetworkInformation;
    use windows::Win32::Networking::NetworkListManager::{INetworkConnection, INetworkListManager, NetworkListManager, NLM_NETWORK_CATEGORY_PUBLIC};
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
    crate::sys::com_mta();
    let want = ip.to_string();
    let adapter = NetworkInformation::GetHostNames().ok().and_then(|names| {
        names.into_iter().find(|h| h.CanonicalName().is_ok_and(|n| n == want.as_str()))?.IPInformation().ok()?.NetworkAdapter().ok()?.NetworkAdapterId().ok()
    });
    let Some(adapter) = adapter else { return false };
    unsafe {
        let Ok(nlm) = CoCreateInstance::<_, INetworkListManager>(&NetworkListManager, None, CLSCTX_ALL) else { return false };
        let Ok(conns) = nlm.GetNetworkConnections() else { return false };
        loop {
            let mut c: [Option<INetworkConnection>; 1] = [None];
            let mut n = 0u32;
            if conns.Next(&mut c, Some(&mut n)).is_err() || n == 0 {
                return false;
            }
            let [Some(c)] = c else { return false };
            if c.GetAdapterId().is_ok_and(|g| g == adapter) {
                return c.GetNetwork().and_then(|net| net.GetCategory()).is_ok_and(|cat| cat == NLM_NETWORK_CATEGORY_PUBLIC);
            }
        }
    }
}

/// Show or hide this PC in phones' Quick Share; on a Public network only with `public_ok`.
/// Call again after a network change (new address or category).
pub fn set_visible(on: bool, public_ok: bool) {
    let ip = crate::share::lan_ip().and_then(|i| match i {
        IpAddr::V4(v) => Some(v),
        IpAddr::V6(_) => None,
    });
    let public = on && !public_ok && ip.is_some_and(on_public_network);
    HIDDEN_PUBLIC.store(public, Ordering::SeqCst);
    with(|s| {
        s.advert = None; // withdraw first: the address may have changed
        if public {
            trace("public network: staying hidden");
        } else if on {
            if let Some(ip) = ip {
                s.advert = mdns::advertise(&s.me.id, &s.me.info, s.port, ip);
            }
        }
        trace(&format!("visible={on} ip={ip:?} advertised={}", s.advert.is_some()));
    });
}

/// The UI's answer to an `Incoming` prompt.
pub fn decide(id: u64, accept: bool) {
    if let Some(h) = with(|s| s.handles.get(&id).cloned()).flatten() {
        h.decide(accept);
    }
}

/// Stop a running transfer (either direction); it ends with `Done { error: "Cancelled" }`.
pub fn cancel(id: u64) {
    if let Some(h) = with(|s| s.handles.get(&id).cloned()).flatten() {
        h.cancel();
    }
}

/// Queue a send; returns its id (progress and `Done` carry it).
pub fn send(dev: Device, what: What) -> u64 {
    let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
    let queued = with(|s| s.jobs.send(Job { id, dev: dev.clone(), what }).is_ok()).unwrap_or(false);
    if !queued {
        post(Event::Done { id, peer: dev.name, out: true, error: Some("Quick Share is off".into()) });
    }
    id
}

/// Look for phones to send to (only while a picker is open: browsing isn't free).
pub fn browse(on: bool) {
    let running = with(|s| s.browse.is_some()).unwrap_or(false);
    if on == running {
        return;
    }
    if !on {
        with(|s| {
            s.browse = None;
            s.devices.clear();
        });
        post(Event::Devices(Vec::new()));
        return;
    }
    let (tx, rx) = mpsc::channel();
    let Some(b) = mdns::browse(tx) else { return };
    let mine = with(|s| s.me.id).unwrap_or_default();
    with(|s| s.browse = Some((b, ble::start())));
    std::thread::spawn(move || {
        // Ends when browsing stops (the sender is dropped).
        for seen in rx {
            let list = with(|s| {
                match &seen {
                    mdns::Seen::Up(f) if f.id != mine => {
                        let id = String::from_utf8_lossy(&f.id).into_owned();
                        match s.devices.iter_mut().find(|d| d.id == id) {
                            Some(d) => d.add(f.addr),
                            None => s.devices.push(Device { id, name: f.name.clone(), addrs: vec![f.addr] }),
                        }
                    }
                    mdns::Seen::Gone(g) => s.devices.retain(|d| d.id.as_bytes() != g),
                    _ => {}
                }
                s.devices.clone()
            });
            if let Some(l) = list {
                post(Event::Devices(l));
            }
        }
    });
}

/// A phone connected: check the limits, then run the session on its own thread.
fn accept(tcp: TcpStream) {
    let Ok(peer) = tcp.peer_addr().map(|a| a.ip()) else { return };
    let allowed = with(|s| {
        let now = Instant::now();
        s.recent.retain(|(_, t)| now.duration_since(*t) < Duration::from_secs(60));
        let tries = s.recent.iter().filter(|(ip, _)| *ip == peer).count();
        if s.conns >= MAX_CONNS || tries >= PER_MINUTE {
            return false;
        }
        s.recent.push_back((peer, now));
        s.conns += 1;
        true
    })
    .unwrap_or(false);
    if !allowed {
        trace(&format!("refused {peer}: busy or too many tries"));
        return; // dropping the stream closes it
    }
    std::thread::spawn(move || {
        let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        trace(&format!("#{id} connection from {peer}"));
        let mut from: Option<String> = None;
        let (mut done, mut last) = (0u64, 0u64);
        let r = session::receive(tcp, &crate::share::inbox(), &mut |n| match n {
            session::Note::Handle(h) => {
                with(|s| s.handles.insert(id, h));
            }
            session::Note::Ask(o) => {
                trace(&format!("#{id} offer from {}: {} files, {} texts", o.from, o.files.len(), o.texts.len()));
                from = Some(o.from.clone());
                post(Event::Incoming { id, from: o.from, pin: o.pin, files: o.files, texts: o.texts });
            }
            session::Note::Progress { done: d, total } => {
                (done, last) = (d, total);
                post(Event::Progress { id, peer: from.clone().unwrap_or_default(), out: false, done: d, total });
            }
            session::Note::File(p) => post(Event::Received { from: from.clone().unwrap_or_default(), path: p.to_string_lossy().into_owned() }),
            session::Note::Text(t) => post(Event::Text { from: from.clone().unwrap_or_default(), text: t }),
            session::Note::Pin(_) => {}
        });
        trace(&format!("#{id} ended: {r:?} ({done}/{last} bytes)"));
        with(|s| {
            s.handles.remove(&id);
            s.conns = s.conns.saturating_sub(1);
        });
        // Only transfers the user saw: a probe or a bad connection stays quiet.
        if let Some(peer) = from {
            post(Event::Done { id, peer, out: false, error: r.err() });
        }
    });
}

fn send_now(job: Job) {
    let Job { id, dev, what } = job;
    let Some(me) = with(|s| session::Me { id: s.me.id, info: s.me.info.clone(), name: s.me.name.clone() }) else {
        post(Event::Done { id, peer: dev.name, out: true, error: Some("Quick Share is off".into()) });
        return;
    };
    trace(&format!("#{id} sending to {} at {:?}", dev.name, dev.addrs));
    let r = session::send(&dev.addrs, &me, &what, &mut |n| match n {
        session::Note::Handle(h) => {
            with(|s| s.handles.insert(id, h));
        }
        session::Note::Pin(pin) => post(Event::Pin { to: dev.name.clone(), pin }),
        session::Note::Progress { done, total } => post(Event::Progress { id, peer: dev.name.clone(), out: true, done, total }),
        _ => {}
    });
    trace(&format!("#{id} send ended: {r:?}"));
    with(|s| s.handles.remove(&id));
    post(Event::Done { id, peer: dev.name, out: true, error: r.err() });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Connection limits: a flood from one address is cut off, without blocking the listener.
    #[test]
    fn floods_are_refused() {
        assert!(start_at("Islet flood test", false, false, "127.0.0.1"));
        let port = with(|s| s.port).unwrap();
        let socks: Vec<TcpStream> = (0..12).filter_map(|_| TcpStream::connect(("127.0.0.1", port)).ok()).collect();
        std::thread::sleep(Duration::from_millis(300));
        let (conns, recent) = with(|s| (s.conns, s.recent.len())).unwrap();
        assert!(conns <= MAX_CONNS, "{conns} sessions running");
        assert!(recent <= PER_MINUTE);
        drop(socks);
        stop();
    }

    /// The real network this PC is on: its category reads without failing (private here).
    #[test]
    fn network_category_reads() {
        if let Some(IpAddr::V4(ip)) = crate::share::lan_ip() {
            eprintln!("{ip} public: {}", on_public_network(ip));
        }
        assert!(!on_public_network(Ipv4Addr::new(203, 0, 113, 9)), "an address we don't own is never public");
    }

    fn lan_v4() -> Ipv4Addr {
        match crate::share::lan_ip() {
            Some(IpAddr::V4(v)) => v,
            _ => panic!("no LAN address"),
        }
    }

    /// With a real phone: `cargo test live_receive -- --ignored --nocapture`, then on the
    /// phone Share → Quick Share → "Islet test". Accepts everything into a temp folder.
    #[test]
    #[ignore]
    fn live_receive() {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(900));
            eprintln!("time's up");
            std::process::exit(0);
        });
        let l = TcpListener::bind("0.0.0.0:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let ip = lan_v4();
        let id = mdns::endpoint_id();
        let _ad = mdns::advertise(&id, &mdns::endpoint_info("Islet test", mdns::LAPTOP), port, ip).expect("advertise");
        let dir = std::env::temp_dir().join("islet-qs-live");
        eprintln!("visible as 'Islet test' ({}) on {ip}:{port}; files go to {}", String::from_utf8_lossy(&id), dir.display());
        for conn in l.incoming() {
            let Ok(tcp) = conn else { continue };
            eprintln!("connection from {:?}", tcp.peer_addr());
            let dir = dir.clone();
            std::thread::spawn(move || {
                let mut h: Option<session::Handle> = None;
                let r = session::receive(tcp, &dir, &mut |n| match n {
                    session::Note::Handle(x) => h = Some(x),
                    session::Note::Ask(o) => {
                        eprintln!("OFFER from {} pin {} files {:?} texts {:?} -> accepting", o.from, o.pin, o.files, o.texts);
                        h.as_ref().unwrap().decide(true);
                    }
                    session::Note::Progress { done, total } => eprintln!("progress {done}/{total}"),
                    session::Note::File(p) => eprintln!("FILE {}", p.display()),
                    session::Note::Text(t) => eprintln!("TEXT {t:?}"),
                    session::Note::Pin(_) => {}
                });
                eprintln!("RESULT {r:?}");
            });
        }
    }

    /// With a real phone visible in Quick Share: `QS_SEND=path-or-text cargo test live_send -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_send() {
        let what = std::env::var("QS_SEND").unwrap_or_else(|_| "Hello from Islet".into());
        let what = if std::path::Path::new(&what).is_file() { What::Files(vec![what.into()]) } else { What::Text(what) };
        let (tx, rx) = mpsc::channel();
        let _b = mdns::browse(tx).expect("browse");
        let _beacon = ble::start();
        eprintln!("ble beacon: {}", _beacon.is_some());
        eprintln!("looking for phones (open Quick Share on the phone, visible to everyone)…");
        let mut found: Option<Device> = None;
        let mut until = Instant::now() + Duration::from_secs(120);
        while let Ok(seen) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            if let mdns::Seen::Up(f) = seen {
                eprintln!("found {} ({}) at {}", f.name, String::from_utf8_lossy(&f.id), f.addr);
                match found.as_mut() {
                    Some(d) => d.add(f.addr),
                    None => {
                        found = Some(Device { id: String::from_utf8_lossy(&f.id).into_owned(), name: f.name, addrs: vec![f.addr] });
                        until = Instant::now() + Duration::from_secs(4); // collect its other addresses
                    }
                }
            }
        }
        let found = found.expect("no phone found");
        let me = session::Me { id: mdns::endpoint_id(), info: mdns::endpoint_info("Islet test", mdns::LAPTOP), name: "Islet test".into() };
        let r = session::send(&found.addrs, &me, &what, &mut |n| match n {
            session::Note::Pin(p) => eprintln!("PIN {p}: accept on the phone"),
            session::Note::Progress { done, total } => eprintln!("progress {done}/{total}"),
            _ => {}
        });
        eprintln!("RESULT {r:?}");
        assert_eq!(r, Ok(()));
    }
}
