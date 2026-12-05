//! System monitor (and the Developer module's local servers). One sampler thread, blocked on
//! its channel while nobody looks; while the Monitor page (or Gaming, or the opt-in CPU alert)
//! wants data it samples at the asked interval and posts a `Sample`. Every number is read from
//! Windows: no estimates, and GPU shows "unavailable" when the counters aren't there.

use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Performance::*;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

use crate::sys;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sample {
    /// 0..100
    pub cpu: f32,
    pub mem_used: u64,
    pub mem_total: u64,
    /// 0..100, None when the GPU engine counters aren't available.
    pub gpu: Option<f32>,
    pub disk_used: u64,
    pub disk_total: u64,
    /// Bytes per second across physical network adapters.
    pub rx: f64,
    pub tx: f64,
}

static TX: OnceLock<Mutex<Sender<u32>>> = OnceLock::new();

/// Sample every `ms` milliseconds (0 = stop). Starts the thread on first use.
pub fn set_interval(ms: u32) {
    let tx = TX.get_or_init(|| {
        let (tx, rx) = channel::<u32>();
        std::thread::spawn(move || {
            let mut s = Sampler::new();
            let mut every = 0u32;
            loop {
                let msg = if every == 0 { rx.recv().map_err(|_| RecvTimeoutError::Disconnected) } else { rx.recv_timeout(Duration::from_millis(every as u64)) };
                match msg {
                    Ok(ms) => {
                        if every == 0 && ms > 0 {
                            s.prime(); // rates need a first reading
                        }
                        every = ms;
                        if ms > 0 {
                            continue;
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => sys::post(sys::WM_APP_SYS, s.sample()),
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        });
        Mutex::new(tx)
    });
    if let Ok(t) = tx.lock() {
        let _ = t.send(ms);
    }
}

struct Sampler {
    cpu: Option<(u64, u64)>,
    net: Option<(u64, u64, std::time::Instant)>,
    gpu: Option<(PDH_HQUERY, PDH_HCOUNTER)>,
}

fn ft(f: FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

impl Sampler {
    fn new() -> Self {
        Self { cpu: None, net: None, gpu: gpu_query() }
    }

    fn prime(&mut self) {
        let _ = self.sample();
    }

    fn sample(&mut self) -> Sample {
        let mut out = Sample::default();
        // CPU: busy share of all cores since the last reading.
        let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
        if unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.is_ok() {
            let (i, t) = (ft(idle), ft(kernel) + ft(user)); // kernel time includes idle
            if let Some((pi, pt)) = self.cpu {
                let dt = t.saturating_sub(pt);
                if dt > 0 {
                    out.cpu = (100.0 * (1.0 - i.saturating_sub(pi) as f64 / dt as f64)).clamp(0.0, 100.0) as f32;
                }
            }
            self.cpu = Some((i, t));
        }
        let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        if unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok() {
            out.mem_total = m.ullTotalPhys;
            out.mem_used = m.ullTotalPhys.saturating_sub(m.ullAvailPhys);
        }
        if let Some((total, free)) = system_drive() {
            out.disk_total = total;
            out.disk_used = total.saturating_sub(free);
        }
        let now = std::time::Instant::now();
        if let Some((rx, tx)) = net_bytes() {
            if let Some((prx, ptx, at)) = self.net {
                let secs = now.duration_since(at).as_secs_f64().max(0.05);
                out.rx = rx.saturating_sub(prx) as f64 / secs;
                out.tx = tx.saturating_sub(ptx) as f64 / secs;
            }
            self.net = Some((rx, tx, now));
        }
        out.gpu = self.gpu.and_then(|(q, c)| gpu_read(q, c));
        out
    }
}

/// Sum of 3D-engine utilisation over every process (what Task Manager's GPU column shows).
fn gpu_query() -> Option<(PDH_HQUERY, PDH_HCOUNTER)> {
    unsafe {
        let mut q = PDH_HQUERY::default();
        if PdhOpenQueryW(PCWSTR::null(), 0, &mut q) != 0 {
            return None;
        }
        let mut c = PDH_HCOUNTER::default();
        if PdhAddEnglishCounterW(q, w!("\\GPU Engine(*engtype_3D)\\Utilization Percentage"), 0, &mut c) != 0 {
            let _ = PdhCloseQuery(q);
            return None;
        }
        let _ = PdhCollectQueryData(q);
        Some((q, c))
    }
}

fn gpu_read(q: PDH_HQUERY, c: PDH_HCOUNTER) -> Option<f32> {
    unsafe {
        if PdhCollectQueryData(q) != 0 {
            return None;
        }
        let (mut size, mut count) = (0u32, 0u32);
        let _ = PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, None);
        if size == 0 {
            return Some(0.0); // no 3D work at all right now
        }
        let mut buf = vec![0u8; size as usize];
        let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
        if PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut count, Some(items)) != 0 {
            return None;
        }
        let sum: f64 = std::slice::from_raw_parts(items, count as usize).iter().map(|i| if i.FmtValue.CStatus == 0 { i.FmtValue.Anonymous.doubleValue } else { 0.0 }).sum();
        Some(sum.clamp(0.0, 100.0) as f32)
    }
}

/// (total, free) bytes of the Windows drive.
fn system_drive() -> Option<(u64, u64)> {
    let root = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into()) + "\\";
    let (mut free, mut total) = (0u64, 0u64);
    unsafe { windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(&windows::core::HSTRING::from(root), Some(&mut free), Some(&mut total), None).ok()? };
    Some((total, free))
}

/// Total received / sent bytes over physical adapters that are up (filters and virtual
/// switches excluded, so traffic isn't counted twice).
fn net_bytes() -> Option<(u64, u64)> {
    use windows::Win32::NetworkManagement::IpHelper::*;
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    unsafe {
        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if GetIfTable2Ex(MibIfTableNormal, &mut table).is_err() || table.is_null() {
            return None;
        }
        let t = &*table;
        let rows = std::slice::from_raw_parts(t.Table.as_ptr(), t.NumEntries as usize);
        let (mut rx, mut tx) = (0u64, 0u64);
        for r in rows {
            let hardware = r.InterfaceAndOperStatusFlags._bitfield & 1 != 0;
            if hardware && r.OperStatus == IfOperStatusUp && r.Type != 24 {
                rx += r.InOctets;
                tx += r.OutOctets;
            }
        }
        FreeMibTable(table as *const _);
        Some((rx, tx))
    }
}

// ---------------- formatting ----------------

pub fn bytes(n: u64) -> String {
    let n = n as f64;
    if n >= 1e12 {
        format!("{:.1} TB", n / 1e12)
    } else if n >= 1e9 {
        format!("{:.1} GB", n / 1e9)
    } else if n >= 1e6 {
        format!("{:.0} MB", n / 1e6)
    } else {
        format!("{:.0} KB", (n / 1e3).max(0.0))
    }
}

pub fn rate(bps: f64) -> String {
    if bps >= 1e6 {
        format!("{:.1} MB/s", bps / 1e6)
    } else if bps >= 1e3 {
        format!("{:.0} KB/s", bps / 1e3)
    } else {
        format!("{:.0} B/s", bps.max(0.0))
    }
}

// ---------------- local servers (Developer) ----------------

#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    pub port: u16,
    pub pid: u32,
    pub name: String,
}

/// Dev runtimes and local servers worth listing. An allowlist: Windows services and ordinary
/// apps also listen on ports, and listing them would be noise.
const DEV: [&str; 34] = [
    "node", "deno", "bun", "python", "pythonw", "py", "java", "javaw", "dotnet", "ruby", "php", "php-cgi", "go", "air", "hugo", "caddy", "nginx", "httpd",
    "docker-proxy", "com.docker.backend", "wslrelay", "postgres", "mysqld", "mariadbd", "redis-server", "mongod", "uvicorn", "gunicorn", "flask", "rails", "puma",
    "cargo", "trunk", "iisexpress",
];

pub fn is_dev_process(name: &str) -> bool {
    let n = name.trim_end_matches(".exe").to_lowercase();
    DEV.contains(&n.as_str()) || n.ends_with("-server") || n.starts_with("vite")
}

/// Listening TCP ports owned by dev processes, lowest port first.
pub fn servers() -> Vec<Server> {
    use windows::Win32::NetworkManagement::IpHelper::*;
    let mut out: Vec<Server> = Vec::new();
    for family in [2u32, 23u32] {
        // AF_INET, AF_INET6
        unsafe {
            let mut size = 0u32;
            let _ = GetExtendedTcpTable(None, &mut size, false, family, TCP_TABLE_OWNER_PID_LISTENER, 0);
            if size == 0 {
                continue;
            }
            let mut buf = vec![0u8; size as usize + 64];
            if GetExtendedTcpTable(Some(buf.as_mut_ptr() as *mut _), &mut size, false, family, TCP_TABLE_OWNER_PID_LISTENER, 0) != 0 {
                continue;
            }
            let n = *(buf.as_ptr() as *const u32) as usize;
            let rows: Vec<(u16, u32)> = if family == 2 {
                let t = &*(buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID);
                std::slice::from_raw_parts(t.table.as_ptr(), n).iter().map(|r| (u16::from_be(r.dwLocalPort as u16), r.dwOwningPid)).collect()
            } else {
                let t = &*(buf.as_ptr() as *const MIB_TCP6TABLE_OWNER_PID);
                std::slice::from_raw_parts(t.table.as_ptr(), n).iter().map(|r| (u16::from_be(r.dwLocalPort as u16), r.dwOwningPid)).collect()
            };
            for (port, pid) in rows {
                if pid <= 4 || out.iter().any(|s| s.port == port) {
                    continue;
                }
                let Some(exe) = sys::pid_exe(pid) else { continue };
                let name = std::path::Path::new(&exe).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                if is_dev_process(&name) {
                    out.push(Server { port, pid, name });
                }
            }
        }
    }
    out.sort_by_key(|s| s.port);
    out
}

/// Look up servers off the UI thread; posts `Box<Vec<Server>>` as WM_APP_SERVERS.
pub fn scan_servers() {
    std::thread::spawn(|| sys::post(sys::WM_APP_SERVERS, servers()));
}

/// End a server's process (after the user confirmed). Fails for processes of other users.
pub fn stop(pid: u32) -> bool {
    use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) else { return false };
        let ok = TerminateProcess(h, 1).is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(h);
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readings_are_real_and_sane() {
        let mut s = Sampler::new();
        s.prime();
        std::thread::sleep(Duration::from_millis(250));
        let x = s.sample();
        assert!((0.0..=100.0).contains(&x.cpu));
        assert!(x.mem_total > 0 && x.mem_used <= x.mem_total);
        assert!(x.disk_total > 0 && x.disk_used <= x.disk_total);
        assert!(x.rx >= 0.0 && x.tx >= 0.0);
        if let Some(g) = x.gpu {
            assert!((0.0..=100.0).contains(&g));
        }
    }

    #[test]
    fn dev_allowlist() {
        assert!(is_dev_process("node.exe"));
        assert!(is_dev_process("python"));
        assert!(is_dev_process("my-api-server"));
        assert!(!is_dev_process("svchost.exe"));
        assert!(!is_dev_process("Spotify"));
    }

    #[test]
    fn formatting() {
        assert_eq!(bytes(1_500_000_000), "1.5 GB");
        assert_eq!(rate(2_500_000.0), "2.5 MB/s");
        assert_eq!(rate(12_000.0), "12 KB/s");
    }
}
