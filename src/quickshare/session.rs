//! One Quick Share connection, either direction. The reading half runs on its own
//! thread and feeds a bounded channel (a slow disk slows the phone down instead of
//! filling memory), so the session can wait for the user (or for the phone) while
//! keep-alives keep flowing both ways every 10 seconds.
//!
//! Receiving (we are the UKEY2 server): connection request → handshake → plaintext
//! connection responses → paired-key frames → introduction → ask the user → accept →
//! file chunks / text → disconnection. Sending is the mirror image.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use prost::Message;

use super::secure::{self, random, Channel};
use super::wire::{self, frame_type, share_type, status, OfflineFrame, PayloadChunk, PayloadTransferFrame, ShareFrame, ShareV1Frame};

/// File chunk size we send (what NearDrop and Android use).
pub const CHUNK: usize = 512 * 1024;
const KEEPALIVE: Duration = Duration::from_secs(10);
const MAX_TEXT: u64 = 1 << 20;
const MAX_FILES: usize = 2000;
/// Bytes payloads (setup frames, text, tiny files) buffered at once.
const MAX_PENDING: usize = 16 << 20;
/// Never fill the disk: keep this much free after a transfer.
const MARGIN: u64 = 512 << 20;
const PROGRESS_EVERY: Duration = Duration::from_millis(100);
/// Frames read ahead of the session (each at most a 512 KiB chunk).
const QUEUE: usize = 32;

/// What the phone offers, for the Accept prompt.
pub struct Offer {
    pub from: String,
    pub pin: String,
    pub files: Vec<(String, u64)>,
    pub texts: Vec<String>,
}

/// What a session reports while it runs.
pub enum Note {
    /// Answer the prompt or stop the transfer through this.
    Handle(Handle),
    /// Receiving: ask the user (answer through the handle).
    Ask(Offer),
    /// Sending: the code the phone shows too.
    Pin(String),
    Progress { done: u64, total: u64 },
    File(PathBuf),
    Text(String),
}

enum Ev {
    Frame(Vec<u8>),
    Closed,
    /// The handle set a flag: look at it now.
    Wake,
}

/// The UI's side of a session. Flags, not queued messages: a cancel takes effect before
/// any frames already read ahead, and never blocks the caller.
#[derive(Clone)]
pub struct Handle {
    ctl: Arc<Ctl>,
    wake: SyncSender<Ev>,
}

#[derive(Default)]
struct Ctl {
    cancel: AtomicBool,
    /// 0 none yet, 1 decline, 2 accept (taken once).
    decision: AtomicU8,
}

impl Handle {
    pub fn decide(&self, accept: bool) {
        self.ctl.decision.store(if accept { 2 } else { 1 }, Ordering::SeqCst);
        let _ = self.wake.try_send(Ev::Wake); // full = the session is busy and checks the flags next anyway
    }

    pub fn cancel(&self) {
        self.ctl.cancel.store(true, Ordering::SeqCst);
        let _ = self.wake.try_send(Ev::Wake);
    }
}

enum Got {
    Bytes(i64, Vec<u8>),
    File(PayloadTransferFrame),
    Disconnected,
    Cancel,
    Decision(bool),
}

type Res<T> = Result<T, String>;

const LOST: &str = "Connection lost";
const BAD: &str = "The phone sent something unexpected";

fn rand_id() -> i64 {
    i64::from_le_bytes(random::<8>())
}

fn share_of(b: &[u8]) -> Option<ShareV1Frame> {
    let v = wire::decode::<ShareFrame>(b).ok()?.v1?;
    super::trace(&format!("<- sharing frame type {}", share_kind(&v)));
    Some(v)
}

fn share_kind(v: &ShareV1Frame) -> i32 {
    v.r#type.unwrap_or(0)
}

fn response(st: i32) -> ShareFrame {
    wire::share(share_type::RESPONSE, |v| v.connection_response = Some(wire::ShareResponseFrame { status: Some(st) }))
}

fn paired_key_encryption() -> ShareFrame {
    wire::share(share_type::PAIRED_KEY_ENCRYPTION, |v| {
        // Meaningless without Google's servers; random is what NearDrop sends and Android accepts.
        v.paired_key_encryption = Some(wire::PairedKeyEncryptionFrame { signed_data: Some(random::<72>().to_vec()), secret_id_hash: Some(random::<6>().to_vec()) });
    })
}

fn paired_key_result() -> ShareFrame {
    wire::share(share_type::PAIRED_KEY_RESULT, |v| v.paired_key_result = Some(wire::PairedKeyResultFrame { status: Some(wire::PAIRED_KEY_UNABLE) }))
}

// ---------------- the encrypted link ----------------

struct Conn {
    tcp: TcpStream,
    ch: Channel,
    rx: Receiver<Ev>,
    handle: Handle,
    last_ka: Instant,
    bytes: HashMap<i64, Vec<u8>>,
    pending: usize,
}

impl Conn {
    fn new(tcp: TcpStream, ch: Channel) -> Res<Conn> {
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let mut r = tcp.try_clone().map_err(|_| LOST)?;
        // The phone keeps the link alive every 10 s; 45 s of silence means it's gone.
        r.set_read_timeout(Some(Duration::from_secs(45))).map_err(|_| LOST)?;
        let t = tx.clone();
        std::thread::spawn(move || loop {
            match wire::read_frame(&mut r) {
                Ok(f) => {
                    if t.send(Ev::Frame(f)).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    super::trace(&format!("reader stopped: {e}"));
                    let _ = t.send(Ev::Closed);
                    break;
                }
            }
        });
        Ok(Conn { tcp, ch, rx, handle: Handle { ctl: Arc::default(), wake: tx }, last_ka: Instant::now(), bytes: HashMap::new(), pending: 0 })
    }

    fn send(&mut self, f: &OfflineFrame) -> Res<()> {
        let b = self.ch.seal(f).map_err(|_| LOST)?;
        wire::write_frame(&mut self.tcp, &b).map_err(|e| {
            super::trace(&format!("write failed: {e}"));
            LOST.to_string()
        })
    }

    /// A bytes payload, the way Android sends them: all of it, then an empty last chunk.
    fn send_bytes(&mut self, id: i64, data: Vec<u8>) -> Res<()> {
        let n = data.len() as i64;
        self.send(&wire::chunk(id, wire::PAYLOAD_BYTES, n, 0, data, false))?;
        self.send(&wire::chunk(id, wire::PAYLOAD_BYTES, n, n, Vec::new(), true))
    }

    fn send_share(&mut self, s: &ShareFrame) -> Res<()> {
        self.send_bytes(rand_id(), s.encode_to_vec())
    }

    /// The next thing worth acting on before `until` (None: time's up). Keep-alives,
    /// half-received bytes payloads and frames we don't use are handled here.
    fn next(&mut self, until: Instant) -> Res<Option<Got>> {
        loop {
            if self.handle.ctl.cancel.load(Ordering::SeqCst) {
                return Ok(Some(Got::Cancel));
            }
            match self.handle.ctl.decision.swap(0, Ordering::SeqCst) {
                0 => {}
                d => return Ok(Some(Got::Decision(d == 2))),
            }
            if self.last_ka.elapsed() >= KEEPALIVE {
                self.send(&wire::keep_alive(false))?;
                self.last_ka = Instant::now();
            }
            let wait = until.saturating_duration_since(Instant::now()).min(KEEPALIVE.saturating_sub(self.last_ka.elapsed()));
            let ev = match self.rx.recv_timeout(wait) {
                Ok(ev) => ev,
                Err(RecvTimeoutError::Timeout) if Instant::now() >= until => return Ok(None),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Err(LOST.into()),
            };
            let bytes = match ev {
                Ev::Closed => return Err(LOST.into()),
                Ev::Wake => continue,
                Ev::Frame(b) => b,
            };
            let f = self.ch.open(&bytes).map_err(|e| {
                super::trace(&format!("can't open frame: {e}"));
                BAD
            })?;
            if wire::frame_kind(&f) != frame_type::PAYLOAD_TRANSFER {
                super::trace(&format!("<- frame type {}", wire::frame_kind(&f)));
            }
            match wire::frame_kind(&f) {
                frame_type::KEEP_ALIVE => {
                    // Answer theirs; never answer an answer (that would ping-pong forever).
                    if f.v1.and_then(|v| v.keep_alive).and_then(|k| k.ack) != Some(true) {
                        self.send(&wire::keep_alive(true))?;
                    }
                }
                frame_type::DISCONNECTION => return Ok(Some(Got::Disconnected)),
                frame_type::PAYLOAD_TRANSFER => {
                    let p = f.v1.and_then(|v| v.payload_transfer).ok_or(BAD)?;
                    match p.payload_header.as_ref().and_then(|h| h.r#type) {
                        Some(wire::PAYLOAD_BYTES) => {
                            if let Some((id, data)) = self.collect(p)? {
                                return Ok(Some(Got::Bytes(id, data)));
                            }
                        }
                        Some(wire::PAYLOAD_FILE) => return Ok(Some(Got::File(p))),
                        _ => {}
                    }
                }
                _ => {} // bandwidth upgrades etc.: we stay on the LAN
            }
        }
    }

    /// Add a bytes-payload chunk; the whole payload once its last chunk is in.
    fn collect(&mut self, p: PayloadTransferFrame) -> Res<Option<(i64, Vec<u8>)>> {
        let (h, c) = (p.payload_header.unwrap_or_default(), p.payload_chunk.unwrap_or_default());
        let id = h.id.ok_or(BAD)?;
        let total = usize::try_from(h.total_size.unwrap_or(0)).map_err(|_| BAD)?;
        let body = c.body.unwrap_or_default();
        let buf = self.bytes.entry(id).or_default();
        let fits = buf.len().checked_add(body.len()).is_some_and(|n| n <= total) && self.pending.saturating_add(body.len()) <= MAX_PENDING;
        if c.offset != i64::try_from(buf.len()).ok() || total > MAX_PENDING || !fits {
            return Err(BAD.into());
        }
        self.pending += body.len();
        buf.extend_from_slice(&body);
        if c.flags.unwrap_or(0) & wire::LAST_CHUNK == 0 {
            return Ok(None);
        }
        let data = self.bytes.remove(&id).unwrap_or_default();
        self.pending = self.pending.saturating_sub(data.len());
        Ok(Some((id, data)))
    }

    /// We stopped it: tell the phone (it shows "cancelled" rather than "failed"), then goodbye.
    fn cancel(mut self) -> String {
        let _ = self.send_share(&wire::share(share_type::CANCEL, |_| {}));
        self.finish();
        "Cancelled".into()
    }

    /// Say goodbye, stop writing, and let the phone read everything before the socket goes
    /// (closing with unread data would reset the connection and could drop our last frames).
    fn finish(mut self) {
        let _ = self.send(&wire::disconnection());
        let _ = self.tcp.shutdown(Shutdown::Write);
        let until = Instant::now() + Duration::from_secs(5);
        while let Ok(ev) = self.rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            if matches!(ev, Ev::Closed) {
                break;
            }
        }
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        let _ = self.tcp.shutdown(Shutdown::Both); // ends the reader thread
    }
}

fn set_timeouts(tcp: &TcpStream) -> Res<()> {
    let _ = tcp.set_nodelay(true);
    tcp.set_read_timeout(Some(Duration::from_secs(10))).map_err(|_| LOST)?;
    tcp.set_write_timeout(Some(Duration::from_secs(30))).map_err(|_| LOST.to_string())
}

fn read_plain(tcp: &TcpStream, want: i32) -> Res<OfflineFrame> {
    let f: OfflineFrame = wire::decode(&wire::read_frame(&mut &*tcp).map_err(|_| LOST)?).map_err(|_| BAD)?;
    if wire::frame_kind(&f) != want {
        return Err(BAD.into());
    }
    Ok(f)
}

// ---------------- receiving ----------------

/// The checked introduction: (payload id, safe name, size) for files, (id, title, size) for texts.
type Plan = (Vec<(i64, String, u64)>, Vec<(i64, String, u64)>);

/// Validate what the phone wants to send. Err = the response status to decline with.
fn check_intro(intro: &wire::IntroductionFrame) -> Result<Plan, i32> {
    let files = intro
        .file_metadata
        .iter()
        .map(|m| Some((m.payload_id?, crate::share::safe_name(m.name.as_deref()?), u64::try_from(m.size?).ok()?)))
        .collect::<Option<Vec<_>>>()
        .ok_or(status::REJECT)?;
    let texts = intro
        .text_metadata
        .iter()
        .map(|m| Some((m.payload_id?, m.text_title.clone().unwrap_or_default(), u64::try_from(m.size.unwrap_or(0)).ok()?)))
        .collect::<Option<Vec<_>>>()
        .ok_or(status::REJECT)?;
    if files.is_empty() && texts.is_empty() {
        return Err(status::UNSUPPORTED_ATTACHMENT_TYPE); // Wi-Fi networks, apps
    }
    if files.len() > MAX_FILES || texts.len() > 16 || texts.iter().any(|t| t.2 > MAX_TEXT) {
        return Err(status::REJECT);
    }
    let mut ids = HashSet::new();
    if !files.iter().map(|f| f.0).chain(texts.iter().map(|t| t.0)).all(|id| ids.insert(id)) {
        return Err(status::REJECT);
    }
    files.iter().try_fold(0u64, |a, f| a.checked_add(f.2)).ok_or(status::REJECT)?;
    Ok((files, texts))
}

/// A file being received: `name.part` until it's complete, deleted if we never finish.
struct Part {
    dest: PathBuf,
    part: PathBuf,
    w: Option<BufWriter<File>>,
    size: u64,
    written: u64,
}

impl Part {
    /// Pick a free name (also free of other `.part`s, ours included) and create its `.part`.
    fn reserve(dir: &Path, name: &str, size: u64) -> Res<Part> {
        let (stem, ext) = match name.rsplit_once('.') {
            Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
            _ => (name.to_string(), String::new()),
        };
        for n in 1..1000 {
            let dest = dir.join(if n == 1 { name.to_string() } else { format!("{stem} ({n}){ext}") });
            let part = PathBuf::from(format!("{}.part", dest.to_string_lossy()));
            if dest.exists() {
                continue;
            }
            if let Ok(f) = std::fs::OpenOptions::new().write(true).create_new(true).open(&part) {
                return Ok(Part { dest, part, w: Some(BufWriter::with_capacity(1 << 20, f)), size, written: 0 });
            }
        }
        Err(format!("Couldn't save {name}"))
    }

    /// Append a chunk at its offset. Ok(true) when the file is complete.
    fn write(&mut self, c: PayloadChunk) -> Res<bool> {
        let body = c.body.unwrap_or_default();
        let end = self.written.checked_add(body.len() as u64).filter(|&e| e <= self.size).ok_or(BAD)?;
        if c.offset != i64::try_from(self.written).ok() {
            return Err(BAD.into());
        }
        let w = self.w.as_mut().ok_or(BAD)?;
        w.write_all(&body).map_err(|_| "Couldn't write the file (disk full?)")?;
        self.written = end;
        if c.flags.unwrap_or(0) & wire::LAST_CHUNK == 0 {
            return Ok(false);
        }
        if self.written != self.size {
            return Err("The file arrived incomplete".into());
        }
        Ok(true)
    }

    /// Flush, rename into place, mark as downloaded from the internet zone.
    fn complete(&mut self) -> Res<PathBuf> {
        let w = self.w.take().ok_or(BAD)?;
        let f = w.into_inner().map_err(|_| "Couldn't write the file")?;
        drop(f);
        std::fs::rename(&self.part, &self.dest).map_err(|_| "Couldn't save the file")?;
        crate::share::mark_downloaded(&self.dest);
        Ok(self.dest.clone())
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        if self.w.take().is_some() {
            let _ = std::fs::remove_file(&self.part); // never finished
        }
    }
}

/// Serve one connection from a phone that wants to send to us.
pub fn receive(tcp: TcpStream, dir: &Path, sink: &mut dyn FnMut(Note)) -> Res<()> {
    set_timeouts(&tcp)?;
    let req = read_plain(&tcp, frame_type::CONNECTION_REQUEST)?;
    let info = req.v1.and_then(|v| v.connection_request).and_then(|r| r.endpoint_info).unwrap_or_default();
    let from = super::mdns::parse_info(&info).map_or_else(|| "A phone".to_string(), |i| i.0);
    super::trace(&format!("request from {from}"));
    let (ch, pin) = secure::server(&mut &tcp).map_err(|e| {
        super::trace(&format!("handshake failed: {e}"));
        "Couldn't set up encryption with the phone"
    })?;
    super::trace(&format!("handshake ok, pin {pin}"));
    read_plain(&tcp, frame_type::CONNECTION_RESPONSE)?;
    wire::write_frame(&mut &tcp, &wire::connection_response().encode_to_vec()).map_err(|_| LOST)?;
    let mut c = Conn::new(tcp, ch)?;
    sink(Note::Handle(c.handle.clone()));
    c.send_share(&paired_key_encryption())?;

    let until = Instant::now() + Duration::from_secs(30);
    let intro = loop {
        match c.next(until)? {
            None => return Err(format!("{from} stopped responding")),
            Some(Got::Bytes(_, b)) => match share_of(&b) {
                Some(v) if share_kind(&v) == share_type::PAIRED_KEY_ENCRYPTION => c.send_share(&paired_key_result())?,
                Some(v) if share_kind(&v) == share_type::INTRODUCTION => break v.introduction.unwrap_or_default(),
                Some(v) if share_kind(&v) == share_type::CANCEL => return Err(format!("{from} cancelled")),
                _ => {}
            },
            Some(Got::Disconnected | Got::Cancel) => return Err(format!("{from} cancelled")),
            Some(_) => {}
        }
    };
    let (files, texts) = match check_intro(&intro) {
        Ok(p) => p,
        Err(st) => {
            c.send_share(&response(st))?;
            c.finish();
            return Err(if st == status::UNSUPPORTED_ATTACHMENT_TYPE { format!("{from} sent something Perch can't receive (only files and text)") } else { format!("{from} sent a transfer Perch refused") });
        }
    };
    let total: u64 = files.iter().map(|f| f.2).sum();
    if !files.is_empty() {
        std::fs::create_dir_all(dir).map_err(|_| "Couldn't create the download folder")?;
        if crate::sys::free_space(dir).is_some_and(|free| total.saturating_add(MARGIN) > free) {
            c.send_share(&response(status::NOT_ENOUGH_SPACE))?;
            c.finish();
            return Err(format!("Not enough disk space for {from}'s files"));
        }
    }

    sink(Note::Ask(Offer { from: from.clone(), pin, files: files.iter().map(|f| (f.1.clone(), f.2)).collect(), texts: texts.iter().map(|t| t.1.clone()).collect() }));
    let until = Instant::now() + Duration::from_secs(60);
    let accepted = loop {
        match c.next(until)? {
            None => {
                c.send_share(&response(status::TIMED_OUT))?;
                c.finish();
                return Err("No answer — declined".into());
            }
            Some(Got::Decision(d)) => break d,
            Some(Got::Cancel) => break false,
            Some(Got::Disconnected) => return Err(format!("{from} cancelled")),
            Some(Got::Bytes(_, b)) if share_of(&b).is_some_and(|v| share_kind(&v) == share_type::CANCEL) => return Err(format!("{from} cancelled")),
            Some(_) => {}
        }
    };
    if !accepted {
        c.send_share(&response(status::REJECT))?;
        c.finish();
        return Ok(());
    }

    let mut parts: HashMap<i64, Part> = HashMap::new();
    for (id, name, size) in &files {
        parts.insert(*id, Part::reserve(dir, name, *size)?);
    }
    let mut want_text: HashSet<i64> = texts.iter().map(|t| t.0).collect();
    c.send_share(&response(status::ACCEPT))?;
    let (mut done, mut last) = (0u64, Instant::now());
    while !parts.is_empty() || !want_text.is_empty() {
        let (id, finished) = match c.next(Instant::now() + Duration::from_secs(60))? {
            None => return Err("The transfer stalled".into()),
            Some(Got::File(p)) => {
                let id = p.payload_header.as_ref().and_then(|h| h.id).ok_or(BAD)?;
                let part = parts.get_mut(&id).ok_or(BAD)?;
                let before = part.written;
                let finished = part.write(p.payload_chunk.unwrap_or_default())?;
                done += part.written - before;
                (id, finished)
            }
            Some(Got::Bytes(id, data)) => {
                if want_text.remove(&id) {
                    sink(Note::Text(String::from_utf8_lossy(&data).into_owned()));
                    continue;
                }
                if let Some(part) = parts.get_mut(&id) {
                    // a small file sent as one bytes payload
                    let n = data.len() as u64;
                    part.write(PayloadChunk { flags: Some(wire::LAST_CHUNK), offset: Some(0), body: Some(data) })?;
                    done += n;
                    (id, true)
                } else if share_of(&data).is_some_and(|v| share_kind(&v) == share_type::CANCEL) {
                    return Err(format!("{from} stopped the transfer"));
                } else {
                    continue;
                }
            }
            Some(Got::Disconnected) => return Err(format!("{from} stopped the transfer")),
            Some(Got::Cancel) => return Err(c.cancel()),
            Some(Got::Decision(_)) => continue,
        };
        if finished {
            if let Some(mut part) = parts.remove(&id) {
                sink(Note::File(part.complete()?));
            }
        }
        if finished || last.elapsed() >= PROGRESS_EVERY {
            last = Instant::now();
            sink(Note::Progress { done, total });
        }
    }
    c.finish();
    Ok(())
}

// ---------------- sending ----------------

pub enum What {
    Files(Vec<PathBuf>),
    Text(String),
}

/// Who we are on the wire.
pub struct Me {
    pub id: [u8; 4],
    pub info: Vec<u8>,
    pub name: String,
}

fn file_type(mime: &str) -> i32 {
    match mime.split('/').next() {
        Some("image") => wire::file_type::IMAGE,
        Some("video") => wire::file_type::VIDEO,
        Some("audio") => wire::file_type::AUDIO,
        _ if mime == "application/pdf" || mime.starts_with("text/") => wire::file_type::DOCUMENT,
        _ => wire::file_type::UNKNOWN,
    }
}

fn is_url(t: &str) -> bool {
    let t = t.trim();
    (t.starts_with("https://") || t.starts_with("http://")) && !t.contains(char::is_whitespace)
}

/// Send files or text to a phone at `addr`. Returns once the phone has everything.
pub fn send(addrs: &[SocketAddr], me: &Me, what: &What, sink: &mut dyn FnMut(Note)) -> Res<()> {
    // Work out the introduction first: unreadable files fail before the phone is bothered.
    let mut files: Vec<(i64, PathBuf, u64)> = Vec::new();
    let mut intro = wire::IntroductionFrame::default();
    let mut text: Option<(i64, Vec<u8>)> = None;
    match what {
        What::Files(list) => {
            for p in list {
                let meta = std::fs::metadata(p).map_err(|_| format!("Can't read {}", p.display()))?;
                if !meta.is_file() {
                    continue; // folders aren't part of the protocol
                }
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
                let mime = crate::localsend::mime(&name);
                let id = rand_id();
                intro.file_metadata.push(wire::FileMetadata {
                    name: Some(name),
                    r#type: Some(file_type(mime)),
                    payload_id: Some(id),
                    size: Some(i64::try_from(meta.len()).map_err(|_| "File too large")?),
                    mime_type: Some(mime.to_string()),
                    id: Some(rand_id()),
                });
                files.push((id, p.clone(), meta.len()));
            }
            if files.is_empty() {
                return Err("Nothing to send (folders can't be sent)".into());
            }
        }
        What::Text(t) => {
            let id = rand_id();
            let title: String = t.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect();
            intro.text_metadata.push(wire::TextMetadata {
                text_title: Some(title),
                r#type: Some(if is_url(t) { wire::text_type::URL } else { wire::text_type::TEXT }),
                payload_id: Some(id),
                size: Some(t.len() as i64),
                id: Some(rand_id()),
            });
            text = Some((id, t.as_bytes().to_vec()));
        }
    }

    // The first address that answers (a phone can have several: Wi-Fi, tether, hotspot).
    let tcp = addrs.iter().find_map(|a| TcpStream::connect_timeout(a, Duration::from_secs(3)).ok()).ok_or("Couldn't reach the phone")?;
    set_timeouts(&tcp)?;
    let req = wire::offline(frame_type::CONNECTION_REQUEST, |v| {
        v.connection_request = Some(wire::ConnectionRequestFrame {
            endpoint_id: Some(String::from_utf8_lossy(&me.id).into_owned()),
            endpoint_name: Some(me.name.clone()),
            mediums: vec![wire::MEDIUM_WIFI_LAN],
            endpoint_info: Some(me.info.clone()),
        });
    });
    wire::write_frame(&mut &tcp, &req.encode_to_vec()).map_err(|_| LOST)?;
    let (ch, pin) = secure::client(&mut &tcp).map_err(|e| {
        super::trace(&format!("handshake failed: {e}"));
        "Couldn't set up encryption with the phone"
    })?;
    super::trace(&format!("handshake ok, pin {pin}"));
    wire::write_frame(&mut &tcp, &wire::connection_response().encode_to_vec()).map_err(|_| LOST)?;
    let resp = read_plain(&tcp, frame_type::CONNECTION_RESPONSE)?;
    if resp.v1.and_then(|v| v.connection_response).and_then(|r| r.response) != Some(wire::RESPONSE_ACCEPT) {
        return Err("The phone refused the connection".into());
    }
    let mut c = Conn::new(tcp, ch)?;
    sink(Note::Handle(c.handle.clone()));
    sink(Note::Pin(pin));
    c.send_share(&paired_key_encryption())?;

    let until = Instant::now() + Duration::from_secs(30);
    loop {
        match c.next(until)? {
            None => return Err("The phone stopped responding".into()),
            Some(Got::Bytes(_, b)) => match share_of(&b) {
                Some(v) if share_kind(&v) == share_type::PAIRED_KEY_ENCRYPTION => c.send_share(&paired_key_result())?,
                Some(v) if share_kind(&v) == share_type::PAIRED_KEY_RESULT => break,
                Some(v) if share_kind(&v) == share_type::CANCEL => return Err("Cancelled on the phone".into()),
                _ => {}
            },
            Some(Got::Disconnected) => return Err("Cancelled on the phone".into()),
            Some(Got::Cancel) => return Err(c.cancel()),
            Some(_) => {}
        }
    }
    c.send_share(&wire::share(share_type::INTRODUCTION, |v| v.introduction = Some(intro)))?;

    let until = Instant::now() + Duration::from_secs(120);
    let st = loop {
        match c.next(until)? {
            None => return Err("The phone didn't answer".into()),
            Some(Got::Bytes(_, b)) => match share_of(&b) {
                Some(v) if share_kind(&v) == share_type::RESPONSE => break v.connection_response.and_then(|r| r.status).unwrap_or(0),
                Some(v) if share_kind(&v) == share_type::CANCEL => return Err("Declined on the phone".into()),
                _ => {}
            },
            Some(Got::Disconnected) => return Err("Declined on the phone".into()),
            Some(Got::Cancel) => return Err(c.cancel()),
            Some(_) => {}
        }
    };
    match st {
        status::ACCEPT => {}
        status::NOT_ENOUGH_SPACE => return Err("The phone is out of space".into()),
        status::TIMED_OUT => return Err("The phone didn't answer in time".into()),
        status::UNSUPPORTED_ATTACHMENT_TYPE => return Err("The phone can't receive this".into()),
        _ => return Err("Declined on the phone".into()),
    }

    if let Some((id, data)) = text {
        c.send_bytes(id, data)?;
    }
    let total: u64 = files.iter().map(|f| f.2).sum();
    let (mut done, mut last) = (0u64, Instant::now());
    for (id, path, size) in &files {
        let mut f = File::open(path).map_err(|_| format!("Can't read {}", path.display()))?;
        let (size_i, mut off) = (i64::try_from(*size).map_err(|_| "File too large")?, 0u64);
        while off < *size {
            let mut body = Vec::with_capacity(CHUNK);
            (&mut f).take((*size - off).min(CHUNK as u64)).read_to_end(&mut body).map_err(|_| format!("Can't read {}", path.display()))?;
            if body.is_empty() {
                return Err(format!("{} changed while sending", path.display()));
            }
            let n = body.len() as u64;
            c.send(&wire::chunk(*id, wire::PAYLOAD_FILE, size_i, off as i64, body, false))?;
            off += n;
            done += n;
            // Anything from the phone (a cancel, keep-alives) without blocking.
            while let Some(g) = c.next(Instant::now())? {
                match g {
                    Got::Disconnected => return Err("The phone stopped the transfer".into()),
                    Got::Cancel => return Err(c.cancel()),
                    Got::Bytes(_, b) if share_of(&b).is_some_and(|v| share_kind(&v) == share_type::CANCEL) => return Err("The phone stopped the transfer".into()),
                    _ => {}
                }
            }
            if last.elapsed() >= PROGRESS_EVERY {
                last = Instant::now();
                sink(Note::Progress { done, total });
            }
        }
        c.send(&wire::chunk(*id, wire::PAYLOAD_FILE, size_i, size_i, Vec::new(), true))?;
    }
    sink(Note::Progress { done, total });
    // The phone disconnects once it has everything: that's our receipt.
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        match c.next(until) {
            Ok(Some(Got::Disconnected)) | Err(_) | Ok(None) => break,
            Ok(Some(Got::Cancel)) => return Err(c.cancel()),
            Ok(Some(_)) => {}
        }
    }
    c.finish();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("perch-qs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn me() -> Me {
        Me { id: *b"TEST", info: super::super::mdns::endpoint_info("Perch test", 3), name: "Perch test".into() }
    }

    #[derive(Default)]
    struct Seen {
        files: Vec<PathBuf>,
        texts: Vec<String>,
        offer: Option<Offer>,
        pin: Option<String>,
    }

    /// Run a receiver on loopback that answers `accept`, and a sender; return both results.
    fn transfer(dir: &Path, what: What, accept: bool) -> (Res<()>, Res<()>, Seen, Option<String>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Seen::default()));
        let (d, s) = (dir.to_path_buf(), seen.clone());
        let rx = std::thread::spawn(move || {
            let (tcp, _) = l.accept().unwrap();
            let mut handle: Option<Handle> = None;
            receive(tcp, &d, &mut |n| match n {
                Note::Handle(h) => handle = Some(h),
                Note::Ask(o) => {
                    let mut s = s.lock().unwrap();
                    s.pin = Some(o.pin.clone());
                    s.offer = Some(o);
                    let _ = handle.as_ref().unwrap().decide(accept);
                }
                Note::File(p) => s.lock().unwrap().files.push(p),
                Note::Text(t) => s.lock().unwrap().texts.push(t),
                _ => {}
            })
        });
        let mut pin = None;
        let sent = send(&[addr], &me(), &what, &mut |n| {
            if let Note::Pin(p) = n {
                pin = Some(p);
            }
        });
        let got = rx.join().unwrap();
        let seen = std::mem::take(&mut *seen.lock().unwrap());
        (sent, got, seen, pin)
    }

    fn leftovers(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".part")).collect()
    }

    #[test]
    fn text_arrives_and_pins_match() {
        let dir = temp("text");
        let (sent, got, seen, pin) = transfer(&dir, What::Text("hello from the PC".into()), true);
        assert_eq!((sent, got), (Ok(()), Ok(())));
        assert_eq!(seen.texts, vec!["hello from the PC".to_string()]);
        let offer = seen.offer.unwrap();
        assert_eq!(offer.from, "Perch test");
        assert_eq!(offer.texts, vec!["hello from the PC".to_string()]);
        assert_eq!(seen.pin, pin);
        assert_eq!(pin.unwrap().len(), 4);
    }

    #[test]
    fn files_arrive_intact_including_empty_and_duplicate_names() {
        let dir = temp("files");
        let src = temp("files-src");
        let big: Vec<u8> = (0..3_000_017u32).map(|i| (i % 251) as u8).collect(); // several chunks, odd tail
        std::fs::create_dir_all(src.join("a")).unwrap();
        std::fs::write(src.join("photo.jpg"), &big).unwrap();
        std::fs::write(src.join("a").join("photo.jpg"), b"second one").unwrap();
        std::fs::write(src.join("empty.txt"), b"").unwrap();
        // a file of the same name already in the inbox must not be overwritten
        std::fs::write(dir.join("photo.jpg"), b"keep me").unwrap();
        let what = What::Files(vec![src.join("photo.jpg"), src.join("a").join("photo.jpg"), src.join("empty.txt")]);
        let (sent, got, seen, _) = transfer(&dir, what, true);
        assert_eq!((sent, got), (Ok(()), Ok(())));
        assert_eq!(seen.files.len(), 3);
        assert_eq!(std::fs::read(dir.join("photo.jpg")).unwrap(), b"keep me");
        let mut bodies: Vec<Vec<u8>> = seen.files.iter().map(|p| std::fs::read(p).unwrap()).collect();
        bodies.sort_by_key(|b| b.len());
        assert_eq!(bodies, vec![b"".to_vec(), b"second one".to_vec(), big]);
        assert!(seen.files.iter().all(|p| p.parent() == Some(dir.as_path())));
        // marked as coming from the internet zone, so SmartScreen/Defender check it on open
        let zone = std::fs::read_to_string(format!("{}:Zone.Identifier", seen.files[0].display())).unwrap();
        assert!(zone.contains("ZoneId=3"));
        assert!(leftovers(&dir).is_empty());
    }

    #[test]
    fn decline_reaches_the_sender_and_saves_nothing() {
        let dir = temp("decline");
        let src = temp("decline-src");
        std::fs::write(src.join("x.bin"), [7u8; 1000]).unwrap();
        let (sent, got, seen, _) = transfer(&dir, What::Files(vec![src.join("x.bin")]), false);
        assert_eq!(sent, Err("Declined on the phone".into()));
        assert_eq!(got, Ok(()));
        assert!(seen.files.is_empty());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[test]
    fn a_sender_that_stops_midway_leaves_no_partial_file() {
        let dir = temp("cut");
        let src = temp("cut-src");
        std::fs::write(src.join("big.bin"), vec![1u8; 64 << 20]).unwrap(); // big enough that the cancel lands mid-transfer
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let d = dir.clone();
        let rx = std::thread::spawn(move || {
            let (tcp, _) = l.accept().unwrap();
            let mut handle: Option<Handle> = None;
            receive(tcp, &d, &mut |n| match n {
                Note::Handle(h) => handle = Some(h),
                Note::Ask(_) => {
                    let _ = handle.as_ref().unwrap().decide(true);
                }
                _ => {}
            })
        });
        let mut handle: Option<Handle> = None;
        let sent = send(&[addr], &me(), &What::Files(vec![src.join("big.bin")]), &mut |n| match n {
            Note::Handle(h) => handle = Some(h),
            Note::Progress { done, .. } if done > 1 << 20 => {
                let _ = handle.as_ref().unwrap().cancel();
            }
            _ => {}
        });
        assert_eq!(sent, Err("Cancelled".into()));
        assert!(rx.join().unwrap().is_err());
        assert!(leftovers(&dir).is_empty());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[test]
    fn cancelling_while_receiving_tells_the_sender_and_leaves_nothing() {
        let dir = temp("rcut");
        let src = temp("rcut-src");
        std::fs::write(src.join("big.bin"), vec![2u8; 64 << 20]).unwrap();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let d = dir.clone();
        let rx = std::thread::spawn(move || {
            let (tcp, _) = l.accept().unwrap();
            let mut handle: Option<Handle> = None;
            receive(tcp, &d, &mut |n| match n {
                Note::Handle(h) => handle = Some(h),
                Note::Ask(_) => {
                    let _ = handle.as_ref().unwrap().decide(true);
                }
                Note::Progress { done, .. } if done > 1 << 20 => {
                    let _ = handle.as_ref().unwrap().cancel();
                }
                _ => {}
            })
        });
        let sent = send(&[addr], &me(), &What::Files(vec![src.join("big.bin")]), &mut |_| {});
        assert_eq!(rx.join().unwrap(), Err("Cancelled".into()));
        assert_eq!(sent, Err("The phone stopped the transfer".into()));
        assert!(leftovers(&dir).is_empty());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    }

    /// Throughput of our own stack (crypto + framing + disk), no Wi-Fi in the way:
    /// `cargo test --release throughput -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn throughput() {
        let dir = temp("speed");
        let src = temp("speed-src");
        std::fs::write(src.join("s.bin"), vec![0x5Au8; 256 << 20]).unwrap();
        let t = Instant::now();
        let (sent, got, ..) = transfer(&dir, What::Files(vec![src.join("s.bin")]), true);
        let secs = t.elapsed().as_secs_f64();
        assert_eq!((sent, got), (Ok(()), Ok(())));
        eprintln!("256 MiB in {secs:.2} s = {:.0} MB/s", 268.435456 / secs);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&src);
    }

    #[test]
    fn introductions_are_checked() {
        let file = |name: &str, id: i64, size: i64| wire::FileMetadata { name: Some(name.into()), payload_id: Some(id), size: Some(size), ..Default::default() };
        let intro = |f: Vec<wire::FileMetadata>| wire::IntroductionFrame { file_metadata: f, ..Default::default() };
        // path tricks become plain names
        let (files, _) = check_intro(&intro(vec![file("..\\..\\Windows\\evil.exe", 1, 5), file("../a/b.txt", 2, 1)])).unwrap();
        assert_eq!(files.iter().map(|f| f.1.as_str()).collect::<Vec<_>>(), vec!["evil.exe", "b.txt"]);
        assert_eq!(check_intro(&intro(vec![file("a", 1, -1)])), Err(status::REJECT));
        assert_eq!(check_intro(&intro(vec![file("a", 1, 1), file("b", 1, 1)])), Err(status::REJECT));
        assert_eq!(check_intro(&intro(vec![file("a", 1, i64::MAX), file("b", 2, i64::MAX), file("c", 3, i64::MAX)])), Err(status::REJECT));
        assert_eq!(check_intro(&wire::IntroductionFrame { wifi_credentials_metadata: vec![wire::Empty {}], ..Default::default() }), Err(status::UNSUPPORTED_ATTACHMENT_TYPE));
        let big_text = wire::TextMetadata { payload_id: Some(1), size: Some(2 << 20), ..Default::default() };
        assert_eq!(check_intro(&wire::IntroductionFrame { text_metadata: vec![big_text], ..Default::default() }), Err(status::REJECT));
    }

    #[test]
    fn urls_are_marked() {
        assert!(is_url("https://example.com/a?b=c"));
        assert!(!is_url("see https://example.com"));
        assert_eq!(file_type("image/heic"), wire::file_type::IMAGE);
        assert_eq!(file_type("application/zip"), wire::file_type::UNKNOWN);
    }
}
