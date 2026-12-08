//! Persistent state + pure feature logic (focus, timers, to-do time parsing, notes).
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
    /// The notch is shown at all (off: Perch works without it, the menu bar opens Windows' own panels).
    pub notch: bool,
    /// Islet's icon in the notification area (left click: Settings, right click: menu).
    pub tray_icon: bool,
    /// Ctrl+Alt+T copies text from the screen (offline OCR).
    pub ocr: bool,
    /// Ctrl+Alt+Space opens the Ask bar.
    pub ask_hotkey: bool,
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
    /// Modules pinned to the tab bar, in order (ids from `Page::id`). Everything else is under More.
    pub tabs: Vec<String>,
    /// Motion profile: 0 snappy, 1 balanced, 2 expressive, 3 reduced.
    pub motion: u8,
    /// Settings window: light theme (dark by default) and backdrop (0 Mica, 1 Acrylic, 2 Mica Alt).
    pub settings_light: bool,
    pub settings_backdrop: u8,
    /// Game mode switches on by itself while a full-screen app runs.
    pub game_auto: bool,
    /// Peek when CPU stays above 90 % for half a minute (samples every 5 s in the background).
    pub cpu_alerts: bool,
    /// Peek when a download in the Downloads folder finishes.
    pub download_peek: bool,
    /// Peek with a preview when a screenshot is saved.
    pub screenshot_peek: bool,
    /// Settings migrations already applied (0 = a file from before they existed).
    #[serde(default)]
    pub rev: u32,
    /// Look for a new version once a day (nothing installs without the user).
    pub auto_update: bool,
    /// When updates were last looked for (ms since the epoch).
    pub update_checked: u64,
}

/// Default tab bar: the everyday modules (the rest live under More).
pub const DEFAULT_TABS: [&str; 7] = ["media", "calendar", "shelf", "focus", "clipboard", "tasks", "launcher"];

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
            hover_delay_ms: 90,
            close_delay_ms: 80,
            display: 0,
            share: false,
            share_key: String::new(),
            show_clock: true,
            minimal: false,
            notch: true,
            tray_icon: true,
            ocr: true,
            ask_hotkey: true,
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
            tabs: DEFAULT_TABS.iter().map(|s| s.to_string()).collect(),
            motion: 1,
            settings_light: false,
            settings_backdrop: 0,
            game_auto: true,
            cpu_alerts: false,
            download_peek: true,
            screenshot_peek: true,
            auto_update: true,
            update_checked: 0,
            rev: 2,
        }
    }
}

/// The retired kinds (prayer, water, weather) stay in the enum so older state files still load;
/// `Store::load` swaps them for current ones and they're never offered again.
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

pub const WIDGETS: [Widget; 6] = [Widget::Week, Widget::Focus, Widget::WorldClock, Widget::Battery, Widget::Moon, Widget::Countdown];

impl Widget {
    pub fn label(self) -> &'static str {
        match self {
            Widget::Week => "Your week",
            Widget::NextPrayer | Widget::Water | Widget::Weather => "Your week",
            Widget::Focus => "Focus",
            Widget::WorldClock => "World clock",
            Widget::Battery => "Battery",
            Widget::Moon => "Moon",
            Widget::Countdown => "Countdown",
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

/// A quick note (Notes module). The first line is its title.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct NoteDoc {
    pub text: String,
    pub updated: i64,
}

impl NoteDoc {
    pub fn title(&self) -> &str {
        self.text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("New note")
    }
}

/// A saved set of apps that launch together (Workspaces module): full program paths.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Workspace {
    pub name: String,
    pub apps: Vec<String>,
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

/// What a dock slot holds.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DockKind {
    /// Apps-folder id (AUMID or known-folder path) or a program's full path.
    App { app: String },
    /// Any other file or folder, opened with its default handler.
    File { path: String },
    Separator,
    /// Empty space, in tiles.
    Spacer { w: f32 },
    RecycleBin,
    /// Several apps behind one tile (app ids, like `App`).
    Group { name: String, apps: Vec<String> },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct DockItem {
    /// Stable identity (animations follow the item, not its index).
    pub id: u32,
    #[serde(flatten)]
    pub kind: DockKind,
    /// User rename; None = the app's own name.
    #[serde(default)]
    pub label: Option<String>,
}

/// The dock (`crate::dock`): its items and every option. Sizes are DIPs.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct DockCfg {
    pub on: bool,
    pub items: Vec<DockItem>,
    /// Icon pack folder name in `icons\` ("" = none).
    pub icon_pack: String,
    /// Custom icons: lower-case app id or path → image file.
    pub icons: BTreeMap<String, String>,
    /// Style pack drawn over every icon (`dock::icons::STYLES`: 0 Original … 4 Pastel).
    pub icon_style: u8,
    /// Earlier (icon pack, style) choices, newest last: Undo in the icon gallery.
    pub look_undo: Vec<(String, u8)>,
    /// The item set in use, and the others (profiles: Work, Personal …) by name.
    pub profile: String,
    pub profiles: BTreeMap<String, Vec<DockItem>>,
    pub next_id: u32,
    /// Taskbar pins were imported once (first time the dock is turned on).
    pub seeded: bool,
    /// 0 bottom, 1 left, 2 right.
    pub edge: u8,
    /// 0 = primary display, then the others in Windows order (like the notch).
    pub display: u32,
    /// 0 the display above, 1 follow the active window, 2 every display.
    pub mode: u8,
    /// Theme name: built in (`dock::theme::BUILTIN`) or a file in `themes\`.
    pub theme: String,
    /// Distance between the shelf and the screen edge (DIPs, 0–40).
    pub gap: f32,
    /// Where the row sits along its edge: 0 start (left / top), 0.5 centre, 1 end.
    pub along: f32,
    /// Extra space between icons (DIPs at the chosen size, 0–32; shrinks with the icons).
    pub spacing: f32,
    /// Dock size: the shelf's icon cell across the edge (DIPs).
    pub tile: f32,
    /// Icon size inside it (DIPs, never above `tile`); 0 = the usual fill of the cell.
    pub icon: f32,
    pub magnify: bool,
    pub max: f32,
    /// Wave half-width, in tiles.
    pub wave: f32,
    /// Magnification style: 0 Smooth, 1 Wave, 2 Hop, 3 Lens (`dock::geom::Style`).
    pub mag_style: u8,
    /// Magnify only while a key is held: 0 always, 1 Ctrl, 2 Alt, 3 Shift.
    pub mag_key: u8,
    /// Magnify enter / exit speed (× the default springs, 0.5–2).
    pub mag_speed: f32,
    /// How far the icon under the pointer rises, in tiles (0–0.2).
    pub mag_lift: f32,
    /// Pointer smoothing for jittery trackpads: 0 off, 1 light, 2 medium.
    pub smoothing: u8,
    /// 0 frosted glass, 1 clear glass, 2 solid.
    pub glass: u8,
    /// Corner radius as a fraction of the shelf's height.
    pub radius: f32,
    pub shadow: bool,
    pub dots: bool,
    /// Hold the pointer on an open app (or scroll up on it) to see its windows.
    pub previews: bool,
    /// Middle-click on an app: 0 opens a new window, 1 closes its windows.
    pub middle_click: u8,
    pub labels: bool,
    /// Unread notifications per app (from the Notifications module).
    pub badges: bool,
    pub only_running: bool,
    pub dim_minimized: bool,
    pub autohide: bool,
    /// Hide while the app in front is maximized on the dock's display (point at the edge to
    /// bring it back), show again when it's restored or minimized. `autohide` overrides it.
    pub dodge: bool,
    pub reveal_ms: u32,
    /// Slide-speed multiplier (0 = instant).
    pub slide: f32,
    pub hide_fullscreen: bool,
    pub bounce_launch: bool,
    /// A window opened from the dock grows out of its icon (`dock::zoom`).
    pub open_zoom: bool,
    pub bounce_attention: bool,
    /// Motion profile: 0 Apple, 1 Snappy, 2 Playful, 3 Calm, 4 Instant (`dock::MOTIONS`).
    pub motion: u8,
    /// Every dock animation's speed (× durations, 0.5–2).
    pub motion_speed: f32,
    /// Launch bounce height in tiles (0.2–1.2); attention bounces go a little higher.
    pub bounce_height: f32,
    /// Launch bounces: 0 until the app opens, else 1–5.
    pub bounce_count: u8,
    /// 0 hop, 1 hop that decays (1, ½, ¼ …), 2 glow pulse instead of moving.
    pub bounce_style: u8,
    /// Auto-hide: 0 slides off the edge, 1 fades in place.
    pub hide_style: u8,
    /// Clicking the app that's already in front: 0 minimize (like the taskbar), 1 nothing, 2 next window.
    pub front_click: u8,
    /// Ctrl+Alt+D shows / hides the dock.
    pub hotkey: bool,
    /// The taskbar's auto-hide state before "Hide Windows taskbar" changed it (restored later).
    pub taskbar_saved: Option<u32>,
    /// Genie: windows are sucked into their dock icon when minimized and fly back out
    /// (`dock::flight`).
    pub genie: bool,
    /// Genie speed: 0 Normal (0.5 s), 1 Fast (0.35 s), 2 Faster (0.25 s); the motion profile and
    /// speed re-time it like every dock animation.
    pub genie_speed: u8,
    /// How windows go into their icon: 0 Genie, 1 Scale.
    pub min_effect: u8,
    /// Dodging also hides for a window that merely overlaps the dock, not only a maximized one.
    pub smart_hide: bool,
    /// Recently closed apps that aren't pinned stay on the dock, like the Mac's (newest first).
    pub show_recents: bool,
    /// How many recently closed apps it keeps (`RECENT_COUNTS`).
    pub recents: u8,
    /// Minimized windows get a live thumbnail of their own at the end of the dock instead of going
    /// into their app's icon (Muelle's "show minimized windows").
    pub show_minimized: bool,
    /// With a dock on every display, each shows only the windows on its own display (pins stay on
    /// all of them), as Muelle's "dock apps: this display".
    pub per_display: bool,
    /// The dock's size on particular displays, in percent of the set size, by the display's
    /// device name (`\\.\DISPLAY2`); displays not listed use 100.
    pub display_sizes: Vec<(String, u16)>,
    /// Also list windows on other virtual desktops; a click switches there.
    pub show_other_desktops: bool,
    /// The Windows taskbar's pins when the dock last looked (`None` before the first look).
    pub taskbar_pins: Option<Vec<String>>,
    /// The Downloads folder as a stack before the Recycle Bin, and the item that added it.
    pub show_downloads: bool,
    pub downloads_item: Option<u32>,
    /// Set once the dock has been moved onto Muelle's look and feel (`use_muelle_look`); absent in
    /// settings saved before it, so those docks get it once.
    #[serde(default)]
    pub muelle_look: bool,
    /// Which of Muelle's later settings the dock has had (`MUELLE_REV`).
    #[serde(default)]
    pub muelle_rev: u8,
    /// The Mac's standing items (Start, File Explorer, Settings, Store, Downloads, Recycle Bin)
    /// were added once; removing them afterwards sticks.
    #[serde(default)]
    pub essentials: bool,
    /// The Mac dock's apps (Brave as the browser, Mail, Calendar, Photos, Notes...) were added
    /// once, those installed; removing them afterwards sticks.
    #[serde(default)]
    pub mac_apps: bool,
    pub recent: Vec<String>,
}

/// The menu bar (`crate::menubar`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct MenuBarCfg {
    pub on: bool,
    /// Hide automatically: 0 never (it reserves its strip), 1 smart (over maximized windows),
    /// 2 always. Every mode steps aside for full-screen apps.
    pub hide: u8,
    /// 0 the notch's display, 1 every display.
    pub displays: u8,
    /// 0 glass, 1 black like the notch, 2 clear.
    pub look: u8,
    /// 0 time, 1 day and time, 2 date and time.
    pub clock: u8,
    pub control: bool,
    pub battery: bool,
    pub battery_pct: bool,
    pub language: bool,
    pub search: bool,
    /// Running apps' notification-area icons.
    pub tray: bool,
    /// Bluetooth's own item (its panel is also in the Control Center).
    pub bluetooth: bool,
    /// The bell: notifications, with a dot while there are some.
    pub notes: bool,
    /// What's playing, while the notch (which shows it otherwise) is off.
    pub music: bool,
    /// An orange (microphone) or green (camera) dot while an app uses them.
    pub privacy: bool,
    /// CPU and memory use, opening Task Manager.
    pub monitor: bool,
    /// Task View, next to Start.
    pub taskview: bool,
}

impl Default for MenuBarCfg {
    fn default() -> Self {
        Self { on: true, hide: 0, displays: 0, look: 0, clock: 2, control: true, battery: true, battery_pct: true, language: true, search: true, tray: true, bluetooth: false, notes: true, music: true, privacy: true, monitor: false, taskview: false }
    }
}

/// Hot corners (`crate::corners`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct CornersCfg {
    /// Top left, top right, bottom left, bottom right: an index into `corners::ACTIONS` (0 nothing).
    pub actions: [u8; 4],
    /// How long the pointer rests in the corner first (ms): stray flicks do nothing.
    pub delay_ms: u16,
}

impl Default for CornersCfg {
    fn default() -> Self {
        Self { actions: [0; 4], delay_ms: 150 }
    }
}

/// Custom title bars over other apps' windows (`crate::titlebar`). Each override is 0 for "as the
/// style", else a choice (see the Settings rows).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct TitlebarCfg {
    pub on: bool,
    /// Index into `titlebar::look::PRESETS`.
    pub preset: u8,
    /// 1 left, 2 right.
    pub side: u8,
    /// 1 circle, 2 rounded square, 3 pill, 4 square.
    pub shape: u8,
    /// Button size choice (`titlebar::SIZES`).
    pub size: u8,
    /// 1 on hover, 2 always, 3 never.
    pub glyphs: u8,
    /// 1 left, 2 centred, 3 hidden.
    pub title: u8,
    /// Bar colour pair (`titlebar::BARS`).
    pub bar: u8,
    /// Windows 11: tint the window's own caption to the bar's colour.
    pub tint: bool,
    /// Windows 11: resting on the zoom button opens Snap layouts.
    pub snap: bool,
    /// Programs left alone, by file name ("charmap" or "charmap.exe").
    pub excluded: Vec<String>,
}

impl Default for TitlebarCfg {
    fn default() -> Self {
        Self { on: false, preset: 0, side: 0, shape: 0, size: 0, glyphs: 0, title: 0, bar: 0, tint: true, snap: true, excluded: Vec::new() }
    }
}

/// Muelle settings revision: docks that moved to its look before its motion was added get that once.
const MUELLE_REV: u8 = 1;

/// How much of its cell an icon fills by default (the Mac's proportion).
pub const ICON_FILL: f32 = 0.86;

impl Default for DockCfg {
    fn default() -> Self {
        let mut c = Self {
            on: false,
            items: Vec::new(),
            icon_pack: String::new(),
            icons: BTreeMap::new(),
            icon_style: 0,
            look_undo: Vec::new(),
            profile: "Main".into(),
            profiles: BTreeMap::new(),
            next_id: 1,
            seeded: false,
            edge: 0,
            display: 0,
            mode: 0,
            theme: "Apple".into(),
            gap: 6.0,
            along: 0.5,
            spacing: 0.0,
            tile: 48.0,
            icon: 0.0,
            magnify: true,
            max: 96.0,
            wave: 3.0,
            mag_style: 0,
            mag_key: 0,
            mag_speed: 1.0,
            mag_lift: 0.0,
            smoothing: 0,
            glass: 0,
            radius: 0.27,
            shadow: true,
            dots: true,
            previews: true,
            middle_click: 0,
            labels: true,
            badges: false,
            only_running: false,
            dim_minimized: false,
            autohide: false,
            dodge: true,
            reveal_ms: 200,
            slide: 1.0,
            hide_fullscreen: true,
            bounce_launch: true,
            open_zoom: true,
            bounce_attention: true,
            motion: 0,
            motion_speed: 1.0,
            bounce_height: 0.55,
            bounce_count: 0,
            bounce_style: 0,
            hide_style: 0,
            front_click: 0,
            hotkey: true,
            taskbar_saved: None,
            genie: true,
            genie_speed: 1,
            min_effect: 0,
            smart_hide: false,
            show_recents: false,
            recents: 3,
            show_minimized: false,
            per_display: false,
            display_sizes: Vec::new(),
            show_other_desktops: false,
            taskbar_pins: None,
            show_downloads: false,
            downloads_item: None,
            muelle_look: false,
            muelle_rev: 0,
            essentials: true, // new docks get them from `seed`; older files lack the field
            mac_apps: false, // added once Start's list is in
            recent: Vec::new(),
        };
        c.use_muelle_look();
        c
    }
}

impl DockCfg {
    pub fn add(&mut self, at: usize, kind: DockKind) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        self.items.insert(at.min(self.items.len()), DockItem { id, kind, label: None });
        id
    }

    /// Every profile name, the current one included.
    pub fn profile_names(&self) -> Vec<String> {
        let mut v: Vec<String> = self.profiles.keys().cloned().collect();
        if !v.contains(&self.profile) {
            v.push(self.profile.clone());
        }
        v.sort_by_key(|n| n.to_lowercase());
        v
    }

    /// Switch to profile `name`: the current items are kept under the current name, and a new
    /// profile starts as a copy of them.
    pub fn switch_profile(&mut self, name: &str) {
        if name == self.profile || name.trim().is_empty() {
            return;
        }
        let items = self.profiles.remove(name).unwrap_or_else(|| self.items.clone());
        let old = std::mem::replace(&mut self.items, items);
        self.profiles.insert(std::mem::replace(&mut self.profile, name.to_string()), old);
        self.next_id = self.next_id.max(self.items.iter().map(|i| i.id + 1).max().unwrap_or(1));
    }

    /// A new profile (a copy of this one) with the first free "Profile N" name; switches to it.
    pub fn new_profile(&mut self) -> String {
        let names = self.profile_names();
        let name = (2..100).map(|n| format!("Profile {n}")).find(|n| !names.contains(n)).unwrap_or_else(|| "Profile".into());
        self.switch_profile(&name);
        name
    }

    /// Delete the current profile (never the last one) and switch to another.
    pub fn delete_profile(&mut self) {
        let Some(next) = self.profile_names().into_iter().find(|n| *n != self.profile) else { return };
        let items = self.profiles.remove(&next).unwrap_or_default();
        self.items = items;
        self.profile = next;
    }

    /// Choose motion profile `i`: its timing, plus the magnification and bounce styles that go with it.
    pub fn set_motion(&mut self, i: u8) {
        self.motion = i.min(4);
        (self.mag_style, self.bounce_style) = match self.motion {
            2 => (1, 0), // Playful: Wave
            3 => (4, 2), // Calm: launch bounce becomes a glow
            _ => (4, 0), // Elastic, Muelle's
        };
    }

    /// Choose theme `name`: its look, plus the size and magnification it was designed with.
    pub fn set_theme(&mut self, name: &str) {
        let t = crate::dock::theme::resolve(name);
        self.theme = name.to_string();
        if let Some(tile) = t.tile {
            self.set_tile(tile);
            self.icon = 0.0; // a theme's size brings its own proportions
        }
        if let Some(m) = t.magnify {
            self.magnify = m;
        }
        self.gap = t.edge_gap;
    }

    /// The icon drawn in a resting cell (DIPs): the chosen size, or the usual 86 % of the cell.
    pub fn icon_px(&self) -> f32 {
        if self.icon > 0.0 { self.icon.min(self.tile) } else { self.tile * ICON_FILL }
    }

    /// Dock size `t`; the icons keep their size while they fit.
    pub fn set_tile(&mut self, t: f32) {
        if self.icon <= 0.0 {
            self.icon = (self.tile * ICON_FILL).round(); // from now on its own size
        }
        self.tile = t.clamp(16.0, 128.0);
        self.max = self.max.max(self.tile);
        if self.icon > 0.0 {
            self.icon = self.icon.min(self.tile);
        }
    }

    /// Icon size `px`; the dock grows when they wouldn't fit.
    pub fn set_icon(&mut self, px: f32) {
        self.icon = px.clamp(16.0, 128.0);
        if self.icon > self.tile {
            self.set_tile(self.icon);
        }
    }

    /// Use icon pack `pack` ("" = none) with style `style`, remembering the old look for Undo.
    /// False if nothing changed.
    pub fn apply_look(&mut self, pack: &str, style: u8) -> bool {
        let style = style.min(4);
        if self.icon_pack == pack && self.icon_style == style {
            return false;
        }
        self.look_undo.push((std::mem::replace(&mut self.icon_pack, pack.to_string()), std::mem::replace(&mut self.icon_style, style)));
        if self.look_undo.len() > 20 {
            self.look_undo.remove(0);
        }
        true
    }

    /// Back to the look before the last `apply_look`. False if there's nothing to undo.
    pub fn undo_look(&mut self) -> bool {
        let Some((pack, style)) = self.look_undo.pop() else { return false };
        (self.icon_pack, self.icon_style) = (pack, style);
        true
    }

    /// Muelle's dock (crafter-station/Muelle, MIT): its theme, 48 px icons that fill their cell,
    /// 12 px between them, magnified to 77 px over a reach of three icons, on its elastic band.
    /// Only size, theme and magnification change; items and behaviour stay as they are.
    pub fn use_muelle_look(&mut self) {
        self.set_theme("Muelle");
        self.icon = self.tile; // Windows icons fill their square: the dock spaces them
        // A cell is the icon's room (icon / ICON_FILL) plus the spacing: 48 + 12 = 60.
        self.spacing = 48.0 + 12.0 - self.icon / ICON_FILL;
        (self.max, self.wave, self.mag_style, self.magnify) = (77.0, 3.0, 4, true);
        self.muelle_look = true;
        self.use_muelle_motion();
    }

    /// Muelle's motion: icons bounce half their height; auto-hide slides at its "Fast" speed
    /// (ω = 36 rad/s, ~0.18 s; Perch's slide takes 0.3 s at 1.0).
    fn use_muelle_motion(&mut self) {
        self.bounce_height = 0.5;
        self.slide = 0.6;
        self.muelle_rev = MUELLE_REV;
    }

    /// Values from a hand-edited or older file pulled into their ranges.
    pub fn clamp(&mut self) {
        if !self.muelle_look {
            self.use_muelle_look();
        } else if self.muelle_rev < MUELLE_REV {
            self.use_muelle_motion();
        }
        // The first dock's untouched defaults (56 / 112 / 0.33) → the Mac proportions.
        if (self.tile, self.max, self.radius) == (56.0, 112.0, 0.33) {
            (self.tile, self.max, self.radius) = (48.0, 96.0, 0.27);
        }
        self.tile = self.tile.clamp(16.0, 128.0);
        self.max = self.max.clamp(self.tile, 256.0);
        self.icon = if self.icon.is_finite() && self.icon > 0.0 { self.icon.clamp(16.0, self.tile) } else { 0.0 };
        self.wave = self.wave.clamp(1.5, 6.0);
        self.mag_style = self.mag_style.min(4);
        self.mag_speed = if self.mag_speed.is_finite() { self.mag_speed.clamp(0.5, 2.0) } else { 1.0 };
        self.mag_lift = if self.mag_lift.is_finite() { self.mag_lift.clamp(0.0, 0.2) } else { 0.0 };
        self.smoothing = self.smoothing.min(2);
        self.gap = if self.gap.is_finite() { self.gap.clamp(0.0, 40.0) } else { 6.0 };
        self.spacing = if self.spacing.is_finite() { self.spacing.clamp(0.0, 32.0) } else { 0.0 };
        self.along = if self.along.is_finite() { self.along.clamp(0.0, 1.0) } else { 0.5 };
        self.radius = self.radius.clamp(0.2, 0.5);
        self.slide = self.slide.clamp(0.0, 2.0);
        self.motion = self.motion.min(4);
        self.motion_speed = if self.motion_speed.is_finite() { self.motion_speed.clamp(0.5, 2.0) } else { 1.0 };
        self.bounce_height = if self.bounce_height.is_finite() { self.bounce_height.clamp(0.2, 1.2) } else { 0.55 };
        self.bounce_count = self.bounce_count.min(5);
        self.bounce_style = self.bounce_style.min(2);
        self.hide_style = self.hide_style.min(1);
        self.middle_click = self.middle_click.min(1);
        self.reveal_ms = self.reveal_ms.min(2000);
        self.edge = self.edge.min(2);
        self.glass = self.glass.min(2);
        self.front_click = self.front_click.min(2);
        self.mode = self.mode.min(2);
        self.icon_style = self.icon_style.min(4);
        self.look_undo.truncate(20);
        self.next_id = self.next_id.max(self.items.iter().map(|i| i.id + 1).max().unwrap_or(1));
    }
}

/// Shelf capacity: references to files (never copies), so this bounds thumbnails and the list.
pub const SHELF_MAX: usize = 120;

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Store {
    pub settings: Settings,
    pub shelf: Vec<String>,
    pub todos: Vec<Todo>,
    pub focus: FocusCfg,
    pub widgets: WidgetCfg,
    /// Module the notch opens on (a `Page::id`).
    pub last_page: String,
    /// Notifications at or before this instant are hidden ("Clear").
    pub notes_cleared_at: i64,
    pub notes: Vec<NoteDoc>,
    /// Apps pinned in the launcher (AppUserModelIDs / parsing names).
    pub launcher_pins: Vec<String>,
    /// Launch counts, so frequent apps rank first.
    pub launcher_uses: BTreeMap<String, u32>,
    pub workspaces: Vec<Workspace>,
    /// Countdown timer length in seconds (Focus → Timer).
    pub timer_secs: u32,
    pub dock: DockCfg,
    pub titlebar: TitlebarCfg,
    pub corners: CornersCfg,
    pub menubar: MenuBarCfg,
}

fn path() -> Option<PathBuf> {
    Some(data_dir()?.join("state.json"))
}

/// `%APPDATA%\Perch`. The first call moves an older `%APPDATA%\Islet` there (the app's
/// former name); if that move fails (a file still open) the old folder keeps being used.
pub fn data_dir() -> Option<PathBuf> {
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        // Tests never read or write the user's data (or start their sharing with their key).
        let base = if cfg!(test) { std::env::temp_dir().join(format!("perch-test-{}", std::process::id())) } else { PathBuf::from(std::env::var_os("APPDATA")?) };
        let (new, old) = (base.join("Perch"), base.join("Islet"));
        if !new.exists() && old.is_dir() && std::fs::rename(&old, &new).is_err() {
            return Some(old);
        }
        Some(new)
    })
    .clone()
}

impl Store {
    pub fn load() -> Self {
        let Some(p) = path() else { return Self::default() };
        let Ok(text) = std::fs::read_to_string(&p) else { return Self::default() };
        let bak = p.with_extension("bak.json");
        match Self::from_text(&text) {
            Some(s) => {
                // A known-good copy for the day state.json is damaged.
                let _ = std::fs::write(&bak, &text);
                s
            }
            None => {
                // Keep the user's data for inspection instead of clobbering it on next save, and
                // fall back to the last good copy before the defaults.
                let _ = std::fs::rename(&p, p.with_extension("corrupt.json"));
                std::fs::read_to_string(&bak).ok().and_then(|t| Self::from_text(&t)).unwrap_or_default()
            }
        }
    }

    /// Parse a state file and bring old values up to date.
    fn from_text(text: &str) -> Option<Self> {
        match serde_json::from_str::<Store>(text.trim_start_matches('\u{feff}')) {
            Ok(mut s) => {
                // Old defaults -> new snappier defaults (only if never customised).
                // Hover intent (design reference: 150–250 ms) so passing the pointer to a browser
                // tab doesn't open the notch. Replaces the old instant/70 ms defaults.
                if s.settings.rev < 2 {
                    // 90 ms: enough to ignore a pointer passing over, short enough to feel instant.
                    if matches!(s.settings.hover_delay_ms, 0 | 70 | 180) {
                        s.settings.hover_delay_ms = 90;
                    }
                    s.settings.rev = 2;
                }
                // Retired widgets (prayer, water, weather) become current ones.
                for (i, slot) in s.widgets.slots.iter_mut().enumerate() {
                    if !WIDGETS.contains(slot) {
                        *slot = if i == 0 { Widget::Week } else { Widget::Moon };
                    }
                }
                s.settings.motion = s.settings.motion.min(3);
                if s.settings.tabs.is_empty() {
                    s.settings.tabs = DEFAULT_TABS.iter().map(|t| t.to_string()).collect();
                }
                s.shelf.truncate(SHELF_MAX);
                s.dock.clamp();
                if matches!(s.settings.close_delay_ms, 260 | 150) {
                    s.settings.close_delay_ms = 80; // old defaults → snappier close
                }
                Some(s)
            }
            Err(_) => None,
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

// ---------------- moon ----------------

/// Moon phase for a unix-ms instant: (cycle fraction 0..1 where 0 = new, 0.5 = full,
/// illuminated fraction 0..1). Mean synodic month from the 2000-01-06 new moon.
pub fn moon(ms: i64) -> (f64, f64) {
    let jd = ms as f64 / 86_400_000.0 + 2440587.5;
    let age = (jd - 2451550.1).rem_euclid(29.530588853) / 29.530588853;
    (age, (1.0 - (std::f64::consts::TAU * age).cos()) / 2.0)
}

pub fn moon_name(age: f64) -> &'static str {
    match (age * 8.0).round() as i32 % 8 {
        0 => "New moon",
        1 => "Waxing crescent",
        2 => "First quarter",
        3 => "Waxing gibbous",
        4 => "Full moon",
        5 => "Waning gibbous",
        6 => "Last quarter",
        _ => "Waning crescent",
    }
}

// ---------------- countdown timer & stopwatch (monotonic) ----------------

/// Focus → Timer. Runs on the monotonic clock so a changed system time can't shift it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Countdown {
    pub total_ms: i64,
    pub ends_at: Option<std::time::Instant>,
    pub paused_left: Option<i64>,
}

impl Countdown {
    pub fn running(&self) -> bool {
        self.ends_at.is_some()
    }
    pub fn active(&self) -> bool {
        self.ends_at.is_some() || self.paused_left.is_some()
    }
    pub fn left(&self, now: std::time::Instant) -> i64 {
        match (self.ends_at, self.paused_left) {
            (Some(e), _) => e.saturating_duration_since(now).as_millis() as i64,
            (None, Some(p)) => p,
            _ => self.total_ms,
        }
    }
    pub fn progress(&self, now: std::time::Instant) -> f32 {
        1.0 - self.left(now) as f32 / self.total_ms.max(1) as f32
    }
    pub fn start(&mut self, total_ms: i64, now: std::time::Instant) {
        self.total_ms = total_ms.max(1000);
        self.paused_left = None;
        self.ends_at = Some(now + std::time::Duration::from_millis(self.total_ms as u64));
    }
    pub fn toggle(&mut self, total_ms: i64, now: std::time::Instant) {
        match (self.ends_at, self.paused_left) {
            (Some(_), _) => {
                self.paused_left = Some(self.left(now));
                self.ends_at = None;
            }
            (None, Some(p)) => {
                self.ends_at = Some(now + std::time::Duration::from_millis(p as u64));
                self.paused_left = None;
            }
            (None, None) => self.start(total_ms, now),
        }
    }
    pub fn reset(&mut self) {
        self.ends_at = None;
        self.paused_left = None;
    }
    /// True once, when a running timer reaches zero.
    pub fn finished(&mut self, now: std::time::Instant) -> bool {
        if self.ends_at.is_some_and(|e| e <= now) {
            self.reset();
            return true;
        }
        false
    }
}

/// Focus → Stopwatch.
#[derive(Clone, Debug, Default)]
pub struct Stopwatch {
    pub started: Option<std::time::Instant>,
    pub acc_ms: i64,
    /// Lap split times (elapsed at each lap), newest last.
    pub laps: Vec<i64>,
}

impl Stopwatch {
    pub fn running(&self) -> bool {
        self.started.is_some()
    }
    pub fn active(&self) -> bool {
        self.started.is_some() || self.acc_ms > 0
    }
    pub fn elapsed(&self, now: std::time::Instant) -> i64 {
        self.acc_ms + self.started.map_or(0, |s| now.saturating_duration_since(s).as_millis() as i64)
    }
    pub fn toggle(&mut self, now: std::time::Instant) {
        match self.started.take() {
            Some(s) => self.acc_ms += now.saturating_duration_since(s).as_millis() as i64,
            None => self.started = Some(now),
        }
    }
    pub fn lap(&mut self, now: std::time::Instant) {
        if self.running() {
            self.laps.push(self.elapsed(now));
            if self.laps.len() > 99 {
                self.laps.remove(0);
            }
        }
    }
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// "12:34.5" under an hour, "1:02:03" past it.
pub fn stopwatch_text(ms: i64) -> String {
    let ms = ms.max(0);
    let (h, m, s, t) = (ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms / 100 % 10);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m:02}:{s:02}.{t}") }
}

/// "1:05:00" past an hour, else "25:00".
pub fn hmmss(ms: i64) -> String {
    let s = (ms.max(0) + 999) / 1000;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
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
    fn icon_looks_undo_in_order_and_survive_a_reload() {
        let mut d = super::DockCfg::default();
        assert!(!d.undo_look(), "nothing to undo yet");
        assert!(d.apply_look("", 2));
        assert!(d.apply_look("Neon", 2));
        assert!(!d.apply_look("Neon", 2), "same look: no undo step");
        // A restart keeps the history.
        let mut d: super::DockCfg = serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
        assert!(d.undo_look());
        assert_eq!((d.icon_pack.as_str(), d.icon_style), ("", 2));
        assert!(d.undo_look());
        assert_eq!((d.icon_pack.as_str(), d.icon_style), ("", 0), "back to the original icons");
        for i in 0..30 {
            d.apply_look("", (i % 4 + 1) as u8);
        }
        assert_eq!(d.look_undo.len(), 20, "history is capped");
    }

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
    fn timer_pauses_and_finishes_once() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let mut c = Countdown::default();
        c.toggle(60_000, t0);
        assert!(c.running());
        c.toggle(60_000, t0 + Duration::from_secs(20)); // pause with 40 s left
        assert_eq!(c.left(t0 + Duration::from_secs(500)), 40_000);
        c.toggle(60_000, t0 + Duration::from_secs(30)); // resume
        assert!(!c.finished(t0 + Duration::from_secs(60)));
        assert!(c.finished(t0 + Duration::from_secs(71)));
        assert!(!c.finished(t0 + Duration::from_secs(72)), "fires once");
        assert!(!c.active());
    }

    #[test]
    fn stopwatch_laps_and_text() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let mut s = Stopwatch::default();
        s.toggle(t0);
        s.lap(t0 + Duration::from_millis(1500));
        s.toggle(t0 + Duration::from_secs(3)); // stop at 3 s
        assert_eq!(s.elapsed(t0 + Duration::from_secs(99)), 3000);
        assert_eq!(s.laps, vec![1500]);
        assert_eq!(stopwatch_text(61_250), "01:01.2");
        assert_eq!(stopwatch_text(3_723_000), "1:02:03");
        assert_eq!(hmmss(25 * 60_000), "25:00");
        assert_eq!(hmmss(3_900_000), "1:05:00");
    }

    #[test]
    fn countdown_days() {
        assert_eq!(days_until("2026-11-27", "2027-01-01"), Some(35));
        assert_eq!(days_until("2024-02-28", "2024-03-01"), Some(2)); // leap year
        assert_eq!(days_until("2026-01-01", "nope"), None);
    }

    #[test]
    fn old_state_files_still_load() {
        // A state file from before the redesign: water, prayer, page indices, a weather widget.
        let old = r#"{"settings":{"page_order":[0,1,2,3,4,5,6,7],"page_show":[true,true,true,true,true,true,true,true],"mirror_button":true},
            "water":{"goal_ml":3000},"prayer":{"enabled":true},"page":3,"widgets":{"slots":["Weather","NextPrayer"]},
            "shelf":["C:\\a.txt"],"todos":[{"text":"x","done":false,"due":null}]}"#;
        let s: Store = serde_json::from_str(old).expect("loads");
        assert_eq!(s.shelf.len(), 1);
        assert_eq!(s.todos.len(), 1);
        assert_eq!(s.settings.tabs.len(), DEFAULT_TABS.len(), "fresh tab bar");
        assert_eq!(s.settings.motion, 1);
    }

    #[test]
    fn note_titles() {
        let n = NoteDoc { text: "\n  Groceries \n milk".into(), updated: 0 };
        assert_eq!(n.title(), "Groceries");
        assert_eq!(NoteDoc::default().title(), "New note");
    }

    #[test]
    fn moon_phase() {
        // 2024-04-08 18:00 UTC was a new moon (total solar eclipse).
        let (age, lit) = moon(1_712_599_200_000);
        assert!(age < 0.03 || age > 0.97, "{age}");
        assert!(lit < 0.01);
        assert_eq!(moon_name(0.5), "Full moon");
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
        let partial: Store = serde_json::from_str(r#"{"focus":{"focus_min":50}}"#).unwrap();
        assert_eq!(partial.focus.focus_min, 50);
        assert_eq!(partial.focus.short_min, 5);
    }

    #[test]
    fn dock_roundtrip_and_old_files() {
        let mut s = Store::default();
        s.dock.add(0, DockKind::App { app: "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App".into() });
        s.dock.add(1, DockKind::Separator);
        s.dock.add(0, DockKind::Spacer { w: 0.5 });
        let j = serde_json::to_string(&s).unwrap();
        let back: Store = serde_json::from_str(&j).unwrap();
        assert_eq!(back.dock.items, s.dock.items);
        assert_eq!(back.dock.items.iter().map(|i| i.id).collect::<Vec<_>>(), vec![3, 1, 2]);
        // A file from before the dock: off, defaults, no items.
        let old: Store = serde_json::from_str(r#"{"timer_secs":60}"#).unwrap();
        assert!(!old.dock.on && old.dock.items.is_empty() && old.dock.tile == 48.0);
        let mut first = DockCfg { tile: 56.0, max: 112.0, radius: 0.33, ..DockCfg::default() };
        first.clamp();
        assert_eq!((first.tile, first.max, first.radius), (48.0, 96.0, 0.27), "first-version defaults move on");
        let mut mine = DockCfg { tile: 56.0, max: 128.0, ..DockCfg::default() };
        mine.clamp();
        assert_eq!(mine.tile, 56.0, "a chosen size stays");
        // Out-of-range values come back into range; next_id never reuses an id.
        let mut d: DockCfg = serde_json::from_str(r#"{"muelle_look":true,"tile":500,"max":10,"next_id":1,"items":[{"id":9,"kind":"separator"}]}"#).unwrap();
        d.clamp();
        assert_eq!((d.tile, d.max, d.next_id), (128.0, 128.0, 10));
    }

    #[test]
    fn state_text_parses_or_is_rejected_for_the_backup() {
        assert!(Store::from_text("{").is_none(), "a damaged file falls back to state.bak.json");
        let good = serde_json::to_string(&Store::default()).unwrap();
        assert!(Store::from_text(&good).is_some());
        assert!(Store::from_text(&format!("\u{feff}{good}")).is_some(), "a BOM is fine");
    }

    #[test]
    fn dock_profiles_keep_their_own_items() {
        let mut d = DockCfg::default();
        d.add(0, DockKind::App { app: "a".into() });
        let main = d.items.clone();
        assert_eq!(d.new_profile(), "Profile 2");
        assert_eq!(d.items, main, "a new profile starts as a copy");
        d.add(1, DockKind::App { app: "b".into() });
        d.switch_profile("Main");
        assert_eq!(d.items, main);
        d.switch_profile("Profile 2");
        assert_eq!(d.items.len(), 2);
        assert_eq!(d.profile_names(), ["Main", "Profile 2"]);
        d.delete_profile();
        assert_eq!((d.profile.as_str(), d.items.clone()), ("Main", main));
        assert_eq!(d.profile_names(), ["Main"]);
        d.delete_profile();
        assert_eq!(d.profile, "Main", "the last profile stays");
        let g = serde_json::to_string(&DockKind::Group { name: "Dev".into(), apps: vec!["x".into()] }).unwrap();
        assert!(serde_json::from_str::<DockKind>(&g).is_ok(), "{g}");
    }

    #[test]
    fn dock_themes_set_their_size_and_unknown_ones_load() {
        let mut d = DockCfg::default();
        assert_eq!(d.theme, "Muelle");
        d.set_theme("Pill");
        assert_eq!((d.theme.as_str(), d.tile, d.magnify), ("Pill", 40.0, false));
        d.set_theme("Graphite");
        assert_eq!((d.tile, d.magnify), (40.0, false), "themes without a size keep the user's");
        d.set_theme("Apple");
        assert_eq!((d.tile, d.magnify), (48.0, true));
        let old: DockCfg = serde_json::from_str(r#"{"on": true}"#).unwrap();
        assert!(!old.muelle_look, "files from before the Muelle look get it once, on load");
        let mut old = old;
        old.clamp();
        assert_eq!((old.theme.as_str(), old.tile, old.icon, old.max, old.mag_style), ("Muelle", 48.0, 48.0, 77.0, 4));
        assert!((old.icon / ICON_FILL + old.spacing - 60.0).abs() < 1e-3, "a 60 px cell: 48 px icon + 12 px gap");
        old.set_theme("Apple");
        old.clamp();
        assert_eq!(old.theme, "Apple", "only once: a theme chosen later stays");
        assert_eq!((old.bounce_height, old.slide), (0.5, 0.6), "Muelle's motion too");
        let mut earlier: DockCfg = serde_json::from_str(r#"{"muelle_look": true, "theme": "Apple", "slide": 1.0}"#).unwrap();
        earlier.clamp();
        assert_eq!((earlier.theme.as_str(), earlier.slide, earlier.muelle_rev), ("Apple", 0.6, MUELLE_REV), "a dock from before the motion gets only that");
        let j = serde_json::to_string(&DockItem { id: 1, kind: DockKind::RecycleBin, label: None }).unwrap();
        assert!(j.contains("recycle_bin"), "{j}");
    }

    #[test]
    fn dock_and_icon_sizes_move_independently_while_icons_fit() {
        let mut d = DockCfg { icon: 0.0, ..DockCfg::default() };
        assert!((d.icon_px() - 48.0 * ICON_FILL).abs() < 1e-3, "auto: the usual fill");
        d.set_tile(80.0);
        assert_eq!((d.tile, d.icon_px()), (80.0, 41.0), "a bigger dock keeps the icons");
        d.set_icon(30.0);
        assert_eq!((d.tile, d.icon_px()), (80.0, 30.0), "smaller icons keep the dock");
        d.set_icon(100.0);
        assert_eq!((d.tile, d.icon_px()), (100.0, 100.0), "icons that wouldn't fit grow the dock");
        d.set_tile(60.0);
        assert_eq!((d.tile, d.icon_px()), (60.0, 60.0), "a dock smaller than its icons shrinks them");
        assert!(d.max >= d.tile);
        let mut j: DockCfg = serde_json::from_str(r#"{"muelle_look": true, "tile": 50, "icon": 900}"#).unwrap();
        j.clamp();
        assert_eq!(j.icon, 50.0, "a hand-edited icon size fits its dock");
    }
}
