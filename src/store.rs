//! Persistent state + pure feature logic (focus timer, water, to-do time parsing).
//! Saved atomically to %APPDATA%\Islet\state.json. A corrupt file is moved aside,
//! never silently overwritten.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

// ---------------- time ----------------

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Local {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    pub dow: u16, // 0 = Sunday
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
}

pub fn local_at(ms: i64) -> Local {
    let ticks = (ms + 11_644_473_600_000) * 10_000;
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut loc) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        let _ = FileTimeToSystemTime(&ft, &mut utc);
        if SystemTimeToTzSpecificLocalTime(None, &utc, &mut loc).is_err() {
            loc = utc;
        }
    }
    Local { year: loc.wYear, month: loc.wMonth, day: loc.wDay, dow: loc.wDayOfWeek, hour: loc.wHour, minute: loc.wMinute, second: loc.wSecond }
}

impl Local {
    pub fn key(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
    pub fn sec_of_day(&self) -> i64 {
        self.hour as i64 * 3600 + self.minute as i64 * 60 + self.second as i64
    }
    pub fn hhmm(&self) -> String {
        format!("{:02}:{:02}", self.hour, self.minute)
    }
}

pub const DAY_MS: i64 = 86_400_000;

pub fn mmss(ms: i64) -> String {
    let s = (ms.max(0) + 999) / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

// ---------------- persisted state ----------------

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Settings {
    /// Fetch synced lyrics from lrclib.net (the only network call Islet makes).
    pub lyrics: bool,
    /// Show the sung lyric line inside the collapsed notch.
    pub lyrics_compact: bool,
    /// Peek when the track changes.
    pub track_peek: bool,
    /// Show peeks for volume/brightness/battery/etc.
    pub peeks: bool,
    /// Hide the Windows volume/brightness flyout while Islet shows its own.
    pub hide_native_osd: bool,
    pub clipboard_history: bool,
    /// Expanded island is smoked frosted glass (DWM backdrop blur) instead of solid black.
    pub glass: bool,
    /// Animated equalizer in the compact pill while music plays (~30 fps redraw).
    pub live_waveform: bool,
    /// Idle eyes that doze off and wave hello.
    pub companion: bool,
    /// Green/orange dots while the camera/microphone is in use.
    pub privacy_dots: bool,
    /// Notification pill + Today page.
    pub notifications: bool,
    /// Ctrl+Alt+N opens/closes the island.
    pub hotkey: bool,
    pub hide_fullscreen: bool,
    pub hover_delay_ms: u32,
    pub close_delay_ms: u32,
    /// 0 = primary display, then the others in Windows order.
    pub display: u32,
    /// Serve the shelf + clipboard to paired phones on the local network.
    pub share: bool,
    /// Pairing key carried by the QR code; resetting it unpairs every phone.
    pub share_key: String,
    /// Clock (and battery/date) in the idle pill.
    pub show_clock: bool,
    /// A slim notch for screens with thick bezels: idle it's a thin bar, nothing written on it.
    pub minimal: bool,
    /// Islet's icon in the notification area (left click: Settings, right click: menu).
    pub tray_icon: bool,
    /// Ctrl+Alt+T copies text from the screen (offline OCR).
    pub ocr: bool,
    /// Ctrl+Alt+Space opens the Ask bar.
    pub ask_hotkey: bool,
    /// Camera mirror button in the notch header.
    pub mirror_button: bool,
    /// Nearby sharing with the LocalSend app on phones, and the phones that skip the Accept prompt.
    pub ls_enabled: bool,
    pub ls_trusted: Vec<String>,
    /// Android link (KDE Connect) and the paired phones: [device id, name, certificate SHA-256].
    pub kde_enabled: bool,
    pub kde_paired: Vec<[String; 3]>,
    /// Quick Share with Android phones (no app), and whether phones can see this PC.
    pub qs_enabled: bool,
    pub qs_visible: bool,
    /// Also visible on networks Windows calls Public (Windows 11 makes new networks Public by default).
    pub qs_public: bool,
    /// iPhone folder (SMB share) set up, and its password (DPAPI-encrypted for this Windows account).
    pub smb_on: bool,
    pub smb_password: String,
    /// Peek in the notch when a phone's clipboard syncs (off: quiet, like Universal Clipboard).
    pub phone_clip_peek: bool,
    /// New screenshots on this PC go to paired Android phones.
    pub phone_screens: bool,
    /// Gemini API key, DPAPI-encrypted for this Windows user (hex), and its model.
    pub ai_key: String,
    pub ai_model: String,
    /// OpenAI (ChatGPT) and Anthropic (Claude) keys, encrypted the same way, and their models.
    pub openai_key: String,
    pub openai_model: String,
    pub claude_key: String,
    pub claude_model: String,
    /// Which AI the Ask bar starts with: 0 Gemini, 1 ChatGPT, 2 Claude.
    pub ask_provider: u8,
    /// Translate target ("" = the Windows display language).
    pub translate_to: String,
    /// Private iCal address of a calendar (DPAPI-encrypted, hex).
    pub ics_url: String,
    /// Minutes before an event to show its reminder (0 = off).
    pub cal_remind_min: u32,
    /// The island floats a little below the top edge, fully rounded.
    pub floating: bool,
    /// Page order (indices into `app::ALL_PAGES`) and which ones are shown.
    pub page_order: Vec<u8>,
    pub page_show: [bool; 8],
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            lyrics: true,
            lyrics_compact: true,
            track_peek: true,
            peeks: true,
            hide_native_osd: false,
            clipboard_history: true,
            glass: true,
            live_waveform: true,
            companion: true,
            privacy_dots: true,
            notifications: true,
            hotkey: true,
            hide_fullscreen: true,
            hover_delay_ms: 0,
            close_delay_ms: 80,
            display: 0,
            share: false,
            share_key: String::new(),
            show_clock: true,
            minimal: false,
            tray_icon: true,
            ocr: true,
            ask_hotkey: true,
            mirror_button: true,
            ls_enabled: false,
            ls_trusted: Vec::new(),
            kde_enabled: false,
            kde_paired: Vec::new(),
            qs_enabled: !cfg!(test), // tests never advertise on the real network
            qs_visible: true,
            // On: Windows makes new home networks Public, so hiding there hides it from most people.
            // Safe enough: every transfer asks, shows a code, and connections are rate-limited.
            qs_public: true,
            smb_on: false,
            smb_password: String::new(),
            phone_clip_peek: false,
            phone_screens: true,
            ai_key: String::new(),
            ai_model: crate::ask::DEFAULT_MODEL.into(),
            openai_key: String::new(),
            openai_model: crate::ask::Provider::OpenAi.default_model().into(),
            claude_key: String::new(),
            claude_model: crate::ask::Provider::Claude.default_model().into(),
            ask_provider: 0,
            translate_to: String::new(),
            ics_url: String::new(),
            cal_remind_min: 10,
            floating: false,
            page_order: (0..8).collect(),
            page_show: [true; 8],
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct PrayerCfg {
    pub enabled: bool,
    pub lat: f64,
    pub lng: f64,
    pub place: String,
    pub method: crate::prayer::Method,
    pub hanafi: bool,
    pub remind: bool,
    /// Remind this many minutes before (0 = at the time).
    pub before_min: u32,
    /// Pause playing media when a prayer time arrives.
    pub pause_media: bool,
}

impl Default for PrayerCfg {
    fn default() -> Self {
        Self { enabled: false, lat: 0.0, lng: 0.0, place: String::new(), method: crate::prayer::Method::Mwl, hanafi: false, remind: true, before_min: 0, pause_media: true }
    }
}

impl PrayerCfg {
    pub fn located(&self) -> bool {
        self.lat != 0.0 || self.lng != 0.0
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Widget {
    Week,
    NextPrayer,
    Water,
    Focus,
    WorldClock,
    Battery,
    Moon,
    Countdown,
    Weather,
}

pub const WIDGETS: [Widget; 9] = [Widget::Week, Widget::NextPrayer, Widget::Water, Widget::Focus, Widget::WorldClock, Widget::Battery, Widget::Moon, Widget::Countdown, Widget::Weather];

impl Widget {
    pub fn label(self) -> &'static str {
        match self {
            Widget::Week => "Your week",
            Widget::NextPrayer => "Next prayer",
            Widget::Water => "Water",
            Widget::Focus => "Focus",
            Widget::WorldClock => "World clock",
            Widget::Battery => "Battery",
            Widget::Moon => "Moon",
            Widget::Countdown => "Countdown",
            Widget::Weather => "Weather",
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct WidgetCfg {
    pub slots: [Widget; 2],
    pub clock_city: String,
    /// Minutes east of UTC.
    pub clock_offset_min: i32,
    pub countdown_title: String,
    /// YYYY-MM-DD
    pub countdown_date: String,
    /// Windows time zone key (e.g. "Tokyo Standard Time"); DST-aware. Empty = fixed offset.
    pub clock_tz: String,
}

impl Default for WidgetCfg {
    fn default() -> Self {
        Self { slots: [Widget::Week, Widget::Moon], clock_city: "Tokyo".into(), clock_offset_min: 540, countdown_title: "New Year".into(), countdown_date: "2027-01-01".into(), clock_tz: "Tokyo Standard Time".into() }
    }
}

/// Days from `today` (YYYY-MM-DD) to `target` (YYYY-MM-DD); None if unparsable.
pub fn days_until(today: &str, target: &str) -> Option<i64> {
    fn days(s: &str) -> Option<i64> {
        let mut it = s.trim().split('-').map(|p| p.parse::<i64>().ok());
        let (y, m, d) = (it.next()??, it.next()??, it.next()??);
        if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
            return None;
        }
        Some(days_from_civil(y, m, d))
    }
    Some(days(target)? - days(today)?)
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719_468
}

/// Inverse of `days_from_civil`: (year, month, day).
pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

pub fn parse_date(s: &str) -> Option<(i64, i64, i64)> {
    let mut it = s.trim().split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, d) = (it.next()??, it.next()??, it.next()??);
    ((1..=12).contains(&m) && (1..=31).contains(&d)).then_some((y, m, d))
}

pub fn fmt_date(y: i64, m: i64, d: i64) -> String {
    format!("{y:04}-{m:02}-{d:02}")
}

/// A month laid out for a Monday-first calendar: (blank cells before the 1st, days in month).
pub fn month_grid(y: i64, m: i64) -> (i64, i64) {
    let first = days_from_civil(y, m, 1);
    let next = if m == 12 { days_from_civil(y + 1, 1, 1) } else { days_from_civil(y, m + 1, 1) };
    // 1970-01-01 was a Thursday: Monday-based weekday = (days + 3) mod 7.
    ((first + 3).rem_euclid(7), next - first)
}

/// Same day-of-month `months` later, clamped to the month's length.
pub fn add_months(y: i64, m: i64, d: i64, months: i64) -> (i64, i64, i64) {
    let idx = y * 12 + (m - 1) + months;
    let (ny, nm) = (idx.div_euclid(12), idx.rem_euclid(12) + 1);
    let len = days_from_civil(if nm == 12 { ny + 1 } else { ny }, if nm == 12 { 1 } else { nm + 1 }, 1) - days_from_civil(ny, nm, 1);
    (ny, nm, d.min(len))
}

/// Local UTC offset in hours at `ms` (DST-aware via the Windows time zone).
pub fn tz_hours(ms: i64) -> f64 {
    let utc_sod = (ms / 1000).rem_euclid(86_400);
    let mut d = local_at(ms).sec_of_day() - utc_sod;
    if d > 14 * 3600 {
        d -= 86_400;
    } else if d < -12 * 3600 {
        d += 86_400;
    }
    d as f64 / 3600.0
}

/// Unix ms of local midnight for the day containing `ms`.
pub fn local_midnight(ms: i64) -> i64 {
    ms - local_at(ms).sec_of_day() * 1000 - ms.rem_euclid(1000)
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Todo {
    pub text: String,
    pub done: bool,
    pub due: Option<i64>,
    #[serde(default)]
    pub notified: bool,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Water {
    pub bottle_ml: u32,
    pub sip_ml: u32,
    pub goal_ml: u32,
    pub start_hour: u16,
    pub end_hour: u16,
    pub every_min: u32,
    pub reminders: bool,
    pub log: BTreeMap<String, u32>,
    pub last_event: i64,
}

impl Default for Water {
    fn default() -> Self {
        Self { bottle_ml: 500, sip_ml: 250, goal_ml: 2000, start_hour: 9, end_hour: 21, every_min: 60, reminders: true, log: BTreeMap::new(), last_event: 0 }
    }
}

impl Water {
    pub fn on(&self, ms: i64) -> u32 {
        self.log.get(&local_at(ms).key()).copied().unwrap_or(0)
    }

    pub fn add(&mut self, ml: i32, now: i64) {
        let key = local_at(now).key();
        let v = self.log.entry(key).or_insert(0);
        *v = (*v as i32 + ml).max(0) as u32;
        self.last_event = now;
        // keep ~2 months of history
        while self.log.len() > 62 {
            let first = self.log.keys().next().cloned();
            if let Some(k) = first {
                self.log.remove(&k);
            }
        }
    }

    /// Next instant a reminder may fire (None if reminders off or goal reached today).
    pub fn next_reminder(&self, now: i64) -> Option<i64> {
        if !self.reminders || self.on(now) >= self.goal_ml {
            return None;
        }
        // >= now by construction; equal to now means "due" (the scheduler clamps its own minimum).
        let mut t = self.last_event.max(now - self.every_min as i64 * 60_000) + self.every_min as i64 * 60_000;
        let l = local_at(t);
        if l.hour < self.start_hour {
            t += (self.start_hour as i64 * 3600 - l.sec_of_day()) * 1000;
        } else if l.hour >= self.end_hour {
            t += (24 * 3600 - l.sec_of_day() + self.start_hour as i64 * 3600) * 1000;
        }
        Some(t)
    }
}

#[derive(Serialize, Deserialize, Clone, Copy)]
#[serde(default)]
pub struct FocusCfg {
    pub focus_min: u32,
    pub short_min: u32,
    pub long_min: u32,
    pub rounds: u32,
}

impl Default for FocusCfg {
    fn default() -> Self {
        Self { focus_min: 25, short_min: 5, long_min: 15, rounds: 4 }
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Store {
    pub settings: Settings,
    pub shelf: Vec<String>,
    pub todos: Vec<Todo>,
    pub water: Water,
    pub focus: FocusCfg,
    pub prayer: PrayerCfg,
    pub widgets: WidgetCfg,
    pub page: u8,
    /// Notifications at or before this instant are hidden on Today ("Clear").
    pub notes_cleared_at: i64,
}

fn path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("Islet").join("state.json"))
}

impl Store {
    pub fn load() -> Self {
        let Some(p) = path() else { return Self::default() };
        let Ok(text) = std::fs::read_to_string(&p) else { return Self::default() };
        match serde_json::from_str::<Store>(text.trim_start_matches('\u{feff}')) {
            Ok(mut s) => {
                // Old defaults -> new snappier defaults (only if never customised).
                if s.settings.hover_delay_ms == 70 {
                    s.settings.hover_delay_ms = 0;
                }
                // A page order must be a permutation of all pages (new pages may have been added).
                let mut o = s.settings.page_order.clone();
                o.sort_unstable();
                if o != (0..8).collect::<Vec<u8>>() {
                    s.settings.page_order = (0..8).collect();
                }
                if matches!(s.settings.close_delay_ms, 260 | 150) {
                    s.settings.close_delay_ms = 80; // old defaults → snappier close
                }
                s
            }
            Err(_) => {
                // Keep the user's data for inspection instead of clobbering it on next save.
                let _ = std::fs::rename(&p, p.with_extension("corrupt.json"));
                Self::default()
            }
        }
    }

    /// Atomic write: temp file + rename (MoveFileEx REPLACE_EXISTING).
    pub fn save(&self) {
        let Some(p) = path() else { return };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let Ok(json) = serde_json::to_string_pretty(self) else { return };
        let tmp = p.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }
}

// ---------------- focus timer ----------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Ready,
    Focus,
    Short,
    Long,
}

#[derive(Debug, PartialEq, Eq)]
pub enum FocusEvent {
    FocusDone { long: bool },
    BreakDone,
}

#[derive(Clone, Copy, Debug)]
pub struct Focus {
    pub phase: Phase,
    pub round: u32,
    pub ends_at: Option<i64>,
    pub paused_left: Option<i64>,
    pub total: i64,
}

impl Default for Focus {
    fn default() -> Self {
        Self { phase: Phase::Ready, round: 1, ends_at: None, paused_left: None, total: 1 }
    }
}

impl Focus {
    pub fn running(&self) -> bool {
        self.ends_at.is_some()
    }
    pub fn active(&self) -> bool {
        self.phase != Phase::Ready
    }
    pub fn left(&self, now: i64) -> i64 {
        match (self.ends_at, self.paused_left) {
            (Some(e), _) => (e - now).max(0),
            (None, Some(p)) => p,
            _ => 0,
        }
    }
    pub fn progress(&self, now: i64) -> f32 {
        if !self.active() {
            return 0.0;
        }
        1.0 - self.left(now) as f32 / self.total.max(1) as f32
    }

    fn begin(&mut self, phase: Phase, cfg: &FocusCfg, now: i64) {
        let min = match phase {
            Phase::Focus => cfg.focus_min,
            Phase::Short => cfg.short_min,
            Phase::Long => cfg.long_min,
            Phase::Ready => 0,
        };
        self.phase = phase;
        self.total = min as i64 * 60_000;
        self.paused_left = None;
        self.ends_at = (phase != Phase::Ready).then_some(now + self.total);
    }

    pub fn toggle(&mut self, cfg: &FocusCfg, now: i64) {
        match (self.phase, self.ends_at, self.paused_left) {
            (Phase::Ready, _, _) => self.begin(Phase::Focus, cfg, now),
            (_, Some(e), _) => {
                self.paused_left = Some((e - now).max(0));
                self.ends_at = None;
            }
            (_, None, Some(p)) => {
                self.ends_at = Some(now + p);
                self.paused_left = None;
            }
            _ => {}
        }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Finish the current phase now (skip). Returns the event that would have fired.
    pub fn advance(&mut self, cfg: &FocusCfg, now: i64) -> Option<FocusEvent> {
        match self.phase {
            Phase::Focus => {
                let long = self.round % cfg.rounds.max(1) == 0;
                self.begin(if long { Phase::Long } else { Phase::Short }, cfg, now);
                Some(FocusEvent::FocusDone { long })
            }
            Phase::Short | Phase::Long => {
                self.round = if self.phase == Phase::Long { 1 } else { self.round + 1 };
                self.begin(Phase::Ready, cfg, now);
                Some(FocusEvent::BreakDone)
            }
            Phase::Ready => None,
        }
    }

    pub fn tick(&mut self, cfg: &FocusCfg, now: i64) -> Option<FocusEvent> {
        match self.ends_at {
            Some(e) if e <= now => self.advance(cfg, now),
            _ => None,
        }
    }
}

// ---------------- to-do time parsing ----------------

fn parse_clock(t: &str) -> Option<i64> {
    let t: String = t.trim().to_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
    let (body, pm) = if let Some(b) = t.strip_suffix("pm") {
        (b, Some(true))
    } else if let Some(b) = t.strip_suffix("am") {
        (b, Some(false))
    } else {
        (t.as_str(), None)
    };
    let (h, m) = match body.split_once([':', '.']) {
        Some((h, m)) if m.len() == 2 => (h.parse::<i64>().ok()?, m.parse::<i64>().ok()?),
        Some(_) => return None,
        None => (body.parse::<i64>().ok()?, 0),
    };
    if m >= 60 || body.is_empty() {
        return None;
    }
    let h = match pm {
        Some(pm) if (1..=12).contains(&h) => (h % 12) + if pm { 12 } else { 0 },
        Some(_) => return None,
        None if (0..24).contains(&h) && body.contains([':', '.']) => h,
        None => return None, // bare "5" is too ambiguous
    };
    Some(h * 3600 + m * 60)
}

fn parse_relative(t: &str) -> Option<i64> {
    let t: String = t.trim().to_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
    let mut total = 0i64;
    let mut rest = t.as_str();
    while !rest.is_empty() {
        let n_end = rest.find(|c: char| !c.is_ascii_digit())?;
        let n: i64 = rest[..n_end].parse().ok()?;
        rest = &rest[n_end..];
        let u_end = rest.find(|c: char| c.is_ascii_digit()).unwrap_or(rest.len());
        let unit = &rest[..u_end];
        rest = &rest[u_end..];
        total += n * match unit {
            "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
            "m" | "min" | "mins" | "minute" | "minutes" => 60,
            _ => return None,
        };
    }
    (total > 0).then_some(total)
}

/// Split a trailing time off a task: "Call Sam @ 18:30", "stretch at 7pm",
/// "tea in 20m". Returns (task text, seconds from now).
pub fn parse_due(input: &str, now_sec_of_day: i64) -> (String, Option<i64>) {
    let s = input.trim();
    let lower = s.to_lowercase();
    let mut cands: Vec<(usize, usize, bool)> = Vec::new(); // (cut, tail_start, relative)
    if let Some(i) = lower.rfind('@') {
        cands.push((i, i + 1, false));
    }
    for (pat, rel) in [(" at ", false), (" in ", true)] {
        if let Some(i) = lower.rfind(pat) {
            cands.push((i, i + pat.len(), rel));
        }
    }
    cands.sort_by_key(|c| std::cmp::Reverse(c.0));
    for (cut, tail, rel) in cands {
        let t = &s[tail..];
        let secs = if rel {
            parse_relative(t)
        } else {
            parse_clock(t).map(|target| {
                let d = target - now_sec_of_day;
                if d <= 0 { d + 86_400 } else { d }
            })
        };
        if let Some(secs) = secs {
            let text = s[..cut].trim();
            if !text.is_empty() {
                return (text.to_string(), Some(secs));
            }
        }
    }
    (s.to_string(), None)
}

#[cfg(test)]
mod tests {
    #[test]
    fn month_grid_matches_real_calendars() {
        assert_eq!(super::month_grid(2026, 11), (6, 30), "Nov 2026 starts on a Sunday");
        assert_eq!(super::month_grid(2024, 2), (3, 29), "Feb 2024: Thursday, leap year");
        assert_eq!(super::month_grid(2026, 6), (0, 30), "Jun 2026 starts on a Monday");
        assert_eq!(super::month_grid(2025, 12), (0, 31));
    }

    use super::*;

    #[test]
    fn due_parsing() {
        let nine = 9 * 3600;
        assert_eq!(parse_due("Call Sam @ 18:30", nine), ("Call Sam".into(), Some(9 * 3600 + 1800)));
        assert_eq!(parse_due("stretch at 7pm", nine), ("stretch".into(), Some(10 * 3600)));
        assert_eq!(parse_due("tea in 20m", nine), ("tea".into(), Some(1200)));
        assert_eq!(parse_due("deploy in 1h30m", nine), ("deploy".into(), Some(5400)));
        assert_eq!(parse_due("standup at 8:00", nine), ("standup".into(), Some(23 * 3600)));
        assert_eq!(parse_due("meet at the park", nine), ("meet at the park".into(), None));
        assert_eq!(parse_due("buy 5 apples", nine), ("buy 5 apples".into(), None));
        assert_eq!(parse_due("lunch at 12pm", nine), ("lunch".into(), Some(3 * 3600)));
        assert_eq!(parse_due("sleep @ 12am", nine), ("sleep".into(), Some(15 * 3600)));
    }

    #[test]
    fn focus_cycle() {
        let cfg = FocusCfg { focus_min: 1, short_min: 1, long_min: 2, rounds: 2 };
        let mut f = Focus::default();
        f.toggle(&cfg, 0);
        assert_eq!(f.phase, Phase::Focus);
        assert_eq!(f.tick(&cfg, 59_000), None);
        assert_eq!(f.tick(&cfg, 60_000), Some(FocusEvent::FocusDone { long: false }));
        assert_eq!(f.phase, Phase::Short);
        f.toggle(&cfg, 70_000); // pause
        assert!(!f.running());
        assert_eq!(f.left(500_000), 50_000);
        f.toggle(&cfg, 100_000); // resume
        assert_eq!(f.tick(&cfg, 150_000), Some(FocusEvent::BreakDone));
        assert_eq!((f.phase, f.round), (Phase::Ready, 2));
        f.toggle(&cfg, 200_000);
        assert_eq!(f.tick(&cfg, 260_000), Some(FocusEvent::FocusDone { long: true }));
        assert_eq!(f.phase, Phase::Long);
        f.advance(&cfg, 261_000);
        assert_eq!((f.phase, f.round), (Phase::Ready, 1));
    }

    #[test]
    fn water_math() {
        let mut w = Water::default();
        let now = now_ms();
        w.add(250, now);
        w.add(-500, now);
        assert_eq!(w.on(now), 0);
        w.add(2000, now);
        assert!(w.next_reminder(now).is_none(), "goal met → no reminder");
    }

    #[test]
    fn countdown_days() {
        assert_eq!(days_until("2026-11-27", "2027-01-01"), Some(35));
        assert_eq!(days_until("2024-02-28", "2024-03-01"), Some(2)); // leap year
        assert_eq!(days_until("2026-01-01", "nope"), None);
    }

    #[test]
    fn water_reminder_fires_when_interval_elapses() {
        let noon = local_midnight(now_ms()) + 12 * 3_600_000;
        let w = Water { last_event: noon - 2 * 3_600_000, ..Water::default() };
        let t = w.next_reminder(noon).expect("reminders on, goal not met");
        assert!(t <= noon, "due at noon, got +{} ms", t - noon);
        let after = Water { last_event: noon, ..Water::default() };
        assert_eq!(after.next_reminder(noon), Some(noon + 3_600_000));
    }

    #[test]
    fn date_math() {
        for d in [0, 365, 11_017, 19_782, 20_454] {
            let (y, m, dd) = civil_from_days(d);
            assert_eq!(days_from_civil(y, m, dd), d);
        }
        assert_eq!(add_months(2027, 1, 31, 1), (2027, 2, 28));
        assert_eq!(add_months(2026, 12, 15, 1), (2027, 1, 15));
        assert_eq!(add_months(2027, 1, 1, -1), (2026, 12, 1));
    }

    #[test]
    fn civil_days() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2024, 3, 1) - days_from_civil(2024, 2, 28), 2);
    }

    #[test]
    fn store_roundtrip() {
        let mut s = Store::default();
        s.todos.push(Todo { text: "x".into(), done: false, due: Some(5), notified: false });
        let j = serde_json::to_string(&s).unwrap();
        let back: Store = serde_json::from_str(&j).unwrap();
        assert_eq!(back.todos, s.todos);
        let partial: Store = serde_json::from_str(r#"{"water":{"goal_ml":3000}}"#).unwrap();
        assert_eq!(partial.water.goal_ml, 3000);
        assert_eq!(partial.water.sip_ml, 250);
    }
}
