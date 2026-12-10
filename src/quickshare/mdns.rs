//! Quick Share discovery over mDNS, through Windows' own DNS-SD API (Windows 10
//! 1809+). Windows already runs an mDNS responder on UDP 5353, so we register with
//! it instead of opening a second responder that would fight it for the port.
//!
//! Service `_FC9F5ED42C8A._tcp.local`. Instance name = URL-safe base64 of
//! `[0x23, endpoint id (4 ASCII), 0xFC 0x9F 0x5E, 0, 0]`. TXT `n` = URL-safe base64
//! of the endpoint info: `[device type << 1, 16 random bytes, name length, name]`.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::{mpsc, Mutex};

use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::DNS_REQUEST_PENDING;
use windows::Win32::NetworkManagement::Dns::*;

use super::secure::random;

pub const SERVICE: &str = "_FC9F5ED42C8A._tcp.local";
pub const LAPTOP: u8 = 3;

// ---------------- names ----------------

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// URL-safe base64, no padding.
pub fn b64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len() * 4 / 3 + 3);
    for c in data.chunks(3) {
        let n = c.iter().enumerate().fold(0u32, |n, (i, &b)| n | (b as u32) << (16 - 8 * i));
        for i in 0..=c.len() {
            out.push(B64.get((n >> (18 - 6 * i) & 63) as usize).map_or('A', |&b| b as char));
        }
    }
    out
}

/// URL-safe base64 (padding and standard `+/` tolerated).
pub fn unb64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for ch in s.trim_end_matches('=').bytes() {
        let v = match ch {
            b'A'..=b'Z' => ch - b'A',
            b'a'..=b'z' => ch - b'a' + 26,
            b'0'..=b'9' => ch - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6 | v as u32) & 0xFF_FFFF;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

/// 4 random letters and digits: who we are for this run.
pub fn endpoint_id() -> [u8; 4] {
    const ALNUM: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    random::<4>().map(|b| ALNUM.get(b as usize % ALNUM.len()).copied().unwrap_or(b'A'))
}

/// Endpoint info: device type, 16 random bytes, then the name (≤ 255 bytes, whole characters).
pub fn endpoint_info(name: &str, kind: u8) -> Vec<u8> {
    let mut cut = name.len().min(255);
    while !name.is_char_boundary(cut) {
        cut -= 1;
    }
    let name = name.get(..cut).unwrap_or("");
    let mut v = vec![(kind & 7) << 1];
    v.extend_from_slice(&random::<16>());
    v.push(name.len() as u8);
    v.extend_from_slice(name.as_bytes());
    v
}

/// (device name, device type) from endpoint info. Phones visible only to their contacts
/// carry no name (it's encrypted for their contacts): they're named by their type.
pub fn parse_info(b: &[u8]) -> Option<(String, u8)> {
    let first = *b.first()?;
    let kind = (first >> 1) & 7;
    if first & 0x10 != 0 {
        if b.len() < 17 {
            return None;
        }
        let what = match kind {
            2 => "Android tablet",
            3 => "Laptop",
            _ => "Android phone",
        };
        return Some((what.to_string(), kind));
    }
    let len = *b.get(17)? as usize;
    let name = std::str::from_utf8(b.get(18..18 + len)?).ok()?;
    let name: String = name.chars().filter(|c| !c.is_control()).take(40).collect();
    (!name.trim().is_empty()).then_some((name, kind))
}

pub fn instance_name(id: &[u8; 4]) -> String {
    let mut raw = vec![0x23];
    raw.extend_from_slice(id);
    raw.extend_from_slice(&[0xFC, 0x9F, 0x5E, 0, 0]);
    b64(&raw)
}

/// The endpoint id from a (possibly fully qualified) instance name.
pub fn parse_instance(name: &str) -> Option<[u8; 4]> {
    let raw = unb64(name.split('.').next()?)?;
    if raw.len() != 10 || raw.first() != Some(&0x23) || raw.get(5..8) != Some(&[0xFC, 0x9F, 0x5E][..]) {
        return None;
    }
    raw.get(1..5)?.try_into().ok()
}

// ---------------- advertising (so phones see this PC) ----------------

/// A live registration; dropping it withdraws it.
pub struct Advert {
    req: *mut DNS_SERVICE_REGISTER_REQUEST,
}

// The pointer is only touched again in Drop.
unsafe impl Send for Advert {}

unsafe extern "system" fn registered(_status: u32, _ctx: *const core::ffi::c_void, _inst: *const DNS_SERVICE_INSTANCE) {
    // ponytail: nothing to do; the instance passed here isn't freed (ownership is unclear, a few bytes per toggle).
}

/// Advertise this PC to phones on the network.
pub fn advertise(id: &[u8; 4], info: &[u8], port: u16, ip: Ipv4Addr) -> Option<Advert> {
    let host = format!("{}.local", std::env::var("COMPUTERNAME").unwrap_or_else(|_| "perch".into()));
    let service = HSTRING::from(format!("{}.{SERVICE}", instance_name(id)));
    let host = HSTRING::from(host);
    let (key, value) = (HSTRING::from("n"), HSTRING::from(b64(info)));
    let keys = [PCWSTR(key.as_ptr())];
    let values = [PCWSTR(value.as_ptr())];
    let ip4 = u32::from_ne_bytes(ip.octets());
    unsafe {
        let inst = DnsServiceConstructInstance(&service, &host, Some(&ip4), None, port, 0, 0, 1, keys.as_ptr(), values.as_ptr());
        if inst.is_null() {
            return None;
        }
        let req = Box::into_raw(Box::new(DNS_SERVICE_REGISTER_REQUEST {
            Version: DNS_QUERY_REQUEST_VERSION1.0,
            InterfaceIndex: 0,
            pServiceInstance: inst,
            pRegisterCompletionCallback: Some(registered),
            pQueryContext: std::ptr::null_mut(),
            hCredentials: Default::default(),
            unicastEnabled: false.into(),
        }));
        if DnsServiceRegister(req, None) != DNS_REQUEST_PENDING as u32 {
            DnsServiceFreeInstance(inst);
            drop(Box::from_raw(req));
            return None;
        }
        Some(Advert { req })
    }
}

impl Drop for Advert {
    fn drop(&mut self) {
        // ponytail: the request (and its instance) stay allocated: deregistration completes
        // asynchronously and may still read them. A few hundred bytes per toggle.
        unsafe {
            let _ = DnsServiceDeRegister(self.req, None);
        }
    }
}

// ---------------- browsing (phones we can send to) ----------------

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub id: [u8; 4],
    pub name: String,
    pub kind: u8,
    pub addr: SocketAddr,
}

pub enum Seen {
    Up(Found),
    Gone([u8; 4]),
}

/// Where browse/resolve callbacks (on Windows' threads) deliver. One browse at a time.
static SINK: Mutex<Option<mpsc::Sender<Seen>>> = Mutex::new(None);

fn deliver(s: Seen) {
    if let Ok(g) = SINK.lock() {
        if let Some(tx) = g.as_ref() {
            let _ = tx.send(s);
        }
    }
}

pub struct Browse {
    cancel: Box<DNS_SERVICE_CANCEL>,
}

unsafe impl Send for Browse {}

impl Drop for Browse {
    fn drop(&mut self) {
        unsafe {
            let _ = DnsServiceBrowseCancel(&*self.cancel);
        }
        if let Ok(mut g) = SINK.lock() {
            *g = None;
        }
    }
}

unsafe extern "system" fn resolved(status: u32, _ctx: *const core::ffi::c_void, inst: *const DNS_SERVICE_INSTANCE) {
    if inst.is_null() {
        return;
    }
    let i = &*inst;
    super::trace(&format!("resolved status={status} name={:?} ip={:?} if={} port={}", i.pszInstanceName.to_string().ok(), (!i.ip4Address.is_null()).then(|| Ipv4Addr::from((*i.ip4Address).to_ne_bytes())), i.dwInterfaceIndex, i.wPort));
    if status == 0 {
        let found = (|| {
            let id = parse_instance(&i.pszInstanceName.to_string().ok()?)?;
            let ip = (!i.ip4Address.is_null()).then(|| Ipv4Addr::from((*i.ip4Address).to_ne_bytes()))?;
            let mut n = None;
            for k in 0..i.dwPropertyCount as usize {
                let (key, val) = (*i.keys.add(k), *i.values.add(k));
                if !key.is_null() && key.to_string().ok()? == "n" && !val.is_null() {
                    n = Some(val.to_string().ok()?);
                }
            }
            super::trace(&format!("txt n={n:?}"));
            let (name, kind) = parse_info(&unb64(&n?)?)?;
            Some(Found { id, name, kind, addr: SocketAddr::V4(SocketAddrV4::new(ip, i.wPort)) })
        })();
        if let Some(f) = found {
            deliver(Seen::Up(f));
        }
    }
    DnsServiceFreeInstance(inst);
}

unsafe extern "system" fn browsed(status: u32, _ctx: *const core::ffi::c_void, rec: *const DNS_RECORDW) {
    let mut r = rec;
    if status != 0 {
        super::trace(&format!("browse status {status}"));
    }
    while status == 0 && !r.is_null() {
        let x = &*r;
        if x.wType == DNS_TYPE_PTR.0 {
            let target = x.Data.PTR.pNameHost;
            if let Ok(name) = target.to_string() {
                super::trace(&format!("browse ptr {name} ttl={}", x.dwTtl));
                if x.dwTtl == 0 {
                    if let Some(id) = parse_instance(&name) {
                        deliver(Seen::Gone(id)); // goodbye packet
                    }
                } else {
                    resolve(&name);
                }
            }
        }
        r = x.pNext;
    }
    if !rec.is_null() {
        DnsFree(Some(rec as *const _), DnsFreeRecordList);
    }
}

fn resolve(name: &str) {
    // ponytail: the name buffer and cancel handle are leaked; Windows may use them until the
    // callback runs. One resolve per phone sighting, a few dozen bytes each.
    let wide: &'static mut [u16] = Box::leak(name.encode_utf16().chain(Some(0)).collect::<Vec<u16>>().into_boxed_slice());
    let req = DNS_SERVICE_RESOLVE_REQUEST {
        Version: DNS_QUERY_REQUEST_VERSION1.0,
        InterfaceIndex: 0,
        QueryName: PWSTR(wide.as_mut_ptr()),
        pResolveCompletionCallback: Some(resolved),
        pQueryContext: std::ptr::null_mut(),
    };
    let cancel: &'static mut DNS_SERVICE_CANCEL = Box::leak(Box::default());
    unsafe {
        let _ = DnsServiceResolve(&req, cancel);
    }
}

/// Look for phones that are visible in Quick Share. Results arrive on `tx` until dropped.
pub fn browse(tx: mpsc::Sender<Seen>) -> Option<Browse> {
    if let Ok(mut g) = SINK.lock() {
        *g = Some(tx);
    }
    let q = HSTRING::from(SERVICE);
    let req = DNS_SERVICE_BROWSE_REQUEST {
        Version: DNS_QUERY_REQUEST_VERSION1.0,
        InterfaceIndex: 0,
        QueryName: PCWSTR(q.as_ptr()),
        Anonymous: DNS_SERVICE_BROWSE_REQUEST_0 { pBrowseCallback: Some(browsed) },
        pQueryContext: std::ptr::null_mut(),
    };
    let mut cancel = Box::<DNS_SERVICE_CANCEL>::default();
    let r = unsafe { DnsServiceBrowse(&req, &mut *cancel) };
    (r == DNS_REQUEST_PENDING).then_some(Browse { cancel })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips() {
        for n in 0..40 {
            let data: Vec<u8> = (0..n).map(|i| (i * 37 + 11) as u8).collect();
            assert_eq!(unb64(&b64(&data)).unwrap(), data);
        }
        assert_eq!(b64(b"\xfb\xff"), "-_8");
        assert_eq!(unb64("+/8="), Some(b"\xfb\xff".to_vec()));
        assert_eq!(unb64("a*b"), None);
    }

    #[test]
    fn names_and_info_round_trip() {
        let id = *b"AB12";
        let name = instance_name(&id);
        assert_eq!(name.len(), 14);
        assert_eq!(parse_instance(&format!("{name}.{SERVICE}")), Some(id));
        assert_eq!(parse_instance("hello._tcp.local"), None);
        let info = endpoint_info("Galaxy S24 Ultra", 1);
        assert_eq!(info[0], 2);
        assert_eq!(parse_info(&info), Some(("Galaxy S24 Ultra".into(), 1)));
        assert_eq!(parse_info(&endpoint_info("PC", LAPTOP)).unwrap().1, LAPTOP);
        // a long name is cut on a character boundary
        let long = "é".repeat(200);
        let info = endpoint_info(&long, 3);
        assert_eq!(info[17], 254);
        assert!(parse_info(&info).is_some());
        // a phone visible to its contacts only: no name, named by its type (real S24 bytes)
        assert_eq!(parse_info(&unb64("MhUNVJKcBT5VDnqMuutMMtw").unwrap()), Some(("Android phone".into(), 1)));
        // junk doesn't parse
        assert_eq!(parse_info(&[0, 1, 2]), None);
        let id = endpoint_id();
        assert!(id.iter().all(u8::is_ascii_alphanumeric));
    }

    /// Through Windows' real mDNS responder: our own advert shows up when we browse.
    #[test]
    fn advert_is_found_by_browse() {
        let id = endpoint_id();
        let ip = crate::share::lan_ip().and_then(|i| match i {
            std::net::IpAddr::V4(v) => Some(v),
            _ => None,
        });
        let Some(ip) = ip else {
            eprintln!("no LAN address: skipped");
            return;
        };
        let ad = advertise(&id, &endpoint_info("Perch mdns test", LAPTOP), 45999, ip).expect("register");
        let (tx, rx) = mpsc::channel();
        let b = browse(tx).expect("browse");
        let until = std::time::Instant::now() + std::time::Duration::from_secs(15);
        let mut found = None;
        while let Ok(s) = rx.recv_timeout(until.saturating_duration_since(std::time::Instant::now())) {
            if let Seen::Up(f) = s {
                if f.id == id {
                    found = Some(f);
                    break;
                }
            }
        }
        drop(b);
        drop(ad);
        let f = found.expect("our own advert");
        assert_eq!(f.name, "Perch mdns test");
        assert_eq!(f.addr.port(), 45999);
    }
}
