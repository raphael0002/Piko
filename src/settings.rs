//! Settings window. Native Win32 window with a Mica backdrop and a dark title
//! bar, drawn with the same Direct2D + composition pipeline and spring motion
//! as the island. Lives on the UI thread; state is the app's `Store`.

use std::collections::HashMap;
use std::time::Instant;

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::D2D1_FIGURE_BEGIN_FILLED;
use windows::Win32::Graphics::Direct2D::Common::D2D1_FIGURE_END_CLOSED;
use windows::Win32::Graphics::Direct2D::ID2D1Geometry;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{MARGINS, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::anim::{self, Spring};
use crate::app::{App, Editor};
use crate::gfx::*;
use crate::prayer::{self, METHODS};
use crate::store::{self, now_ms, WIDGETS};
use crate::sys;

const W: f32 = 880.0;
const H: f32 = 620.0;
const SIDE: f32 = 220.0;
const ROW: f32 = 54.0;

const BLUE: Rgba = hex(0x0A84FF, 1.0);
const WHITE: Rgba = hex(0xFFFFFF, 1.0);
const DIM: Rgba = hex(0xFFFFFF, 0.6);
const FAINT: Rgba = hex(0xFFFFFF, 0.36);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Key {
    Autostart,
    Display,
    HideFs,
    Hotkey,
    HoverDelay,
    CloseDelay,
    Glass,
    Waveform,
    Companion,
    PrivacyDots,
    Lyrics,
    LyricsCompact,
    TrackPeek,
    Notifications,
    Peeks,
    HideOsd,
    Clipboard,
    FocusMin,
    ShortMin,
    LongMin,
    Rounds,
    WaterGoal,
    WaterSip,
    WaterBottle,
    WaterRemind,
    WaterEvery,
    WaterFrom,
    WaterUntil,
    PrayerOn,
    Lat,
    Lng,
    Locate,
    Method,
    Asr,
    PrayerRemind,
    PrayerBefore,
    PrayerPause,
    Slot0,
    Slot1,
    ClockSearch,
    CdSearch,
    CdDay,
    CdMonth,
    DataFolder,
    PreviewCompanion,
    PreviewCharging,
    PreviewPeeks,
    Share,
    ShareReset,
    ShareShortcuts,
    SmbSetup,
    SmbCopy,
    SmbRemove,
    PreviewLyrics,
    ShowClock,
    Minimal,
    TrayIcon,
    Floating,
    Ocr,
    MirrorButton,
    LsEnabled,
    LsForget,
    PhoneClipPeek,
    PhoneScreens,
    QsEnabled,
    QsVisible,
    QsPublic,
    QsSendTo,
    KdeEnabled,
    KdeForget,
    KdePairQr,
    KdeAlwaysOn,
    AskHotkey,
    IcsUrl,
    CalRemind,
    CalRefresh,
    AiKey,
    AiModel,
    OpenAiKey,
    ClaudeKey,
    AiProvider,
    TranslateTo,
    /// Show/hide or move page #n (index into `app::ALL_PAGES`).
    Page(u8),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SAct {
    Section(u8),
    Toggle(Key),
    Step(Key, i8),
    Field(Key),
    Button(Key),
    /// Pick suggestion #n in a search field's dropdown.
    Pick(Key, u8),
}

enum Row {
    Toggle(Key, &'static str, &'static str),
    Step(Key, &'static str, &'static str),
    Location,
    Button(Key, &'static str, &'static str, &'static str),
    Info(String),
    /// Text field with a live suggestion dropdown (time zones, countdown events).
    Search(Key, &'static str, &'static str),
    /// One notch page: move up/down and show/hide.
    Page(u8),
    /// Plain text field: (key, label, sub-label).
    Text(Key, &'static str, &'static str),
}

const SECTIONS: [&str; 13] = ["General", "Appearance", "Music", "Notifications", "Focus", "Water", "Prayer", "Widgets", "Phone", "Pages", "Ask", "Calendar", "About"];
const PAGE_NAMES: [&str; 8] = ["Music", "Today", "Shelf", "Focus", "Water", "To-do", "Widgets", "Prayer"];

pub struct SettingsWin {
    pub hwnd: HWND,
    gfx: Gfx,
    scale: f32,
    pub dirty: bool,
    pub locating: bool,
    section: u8,
    sfade: Spring,
    side_y: Spring,
    /// Content scroll offset (DIPs), springy like iOS lists.
    scroll: Spring,
    hits: Vec<([f32; 4], SAct)>,
    hot: Option<SAct>,
    press: Option<SAct>,
    tracking: bool,
    hover: HashMap<SAct, Spring>,
    knobs: HashMap<Key, Spring>,
    /// Field being edited. `Editor.focused` = whole value selected (first keystroke replaces it).
    edit: Option<(Key, Editor)>,
    last: Instant,
}

// ---------------- window ----------------

/// Open Settings on a given section (e.g. About from the tray menu).
pub fn open_at(section: u8) {
    open();
    crate::with_app_pub(|a| {
        if let Some(s) = &mut a.settings_win {
            if s.section != section {
                s.section = section;
                s.sfade.snap(1.0);
                s.side_y.snap(section as f32);
                s.scroll.snap(0.0);
            }
            s.dirty = true;
        }
    });
}

pub fn open() {
    if let Some(h) = crate::with_app_pub(|a| a.settings_win.as_ref().map(|s| s.hwnd)).flatten() {
        unsafe {
            let _ = ShowWindow(h, SW_RESTORE);
            let _ = SetForegroundWindow(h);
        }
        return;
    }
    unsafe {
        let Ok(inst) = GetModuleHandleW(None) else { return };
        let class = w!("IsletSettings");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: crate::sys::app_icon().unwrap_or_default(),
            hIconSm: crate::sys::app_icon().unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc); // harmless if already registered
        let dpi = GetDpiForSystem();
        let scale = dpi as f32 / 96.0;
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let (cw, ch) = ((W * scale) as i32, (H * scale) as i32);
        let mut r = RECT { left: 0, top: 0, right: cw, bottom: ch };
        let _ = AdjustWindowRectExForDpi(&mut r, style, false, WS_EX_NOREDIRECTIONBITMAP, dpi);
        let (ww, wh) = (r.right - r.left, r.bottom - r.top);
        let mut wa = RECT::default();
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut wa as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        let (x, y) = (wa.left + (wa.right - wa.left - ww) / 2, wa.top + (wa.bottom - wa.top - wh) / 2);
        let Ok(hwnd) = CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP, class, w!("Islet Settings"), style, x, y, ww, wh, None, None, Some(inst.into()), None) else { return };
        let on = windows::core::BOOL(1);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &on as *const _ as _, 4);
        let mica = DWMSBT_MAINWINDOW;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &mica as *const _ as _, 4);
        let _ = DwmExtendFrameIntoClientArea(hwnd, &MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 });
        let Ok(gfx) = Gfx::new(hwnd, cw as u32, ch as u32) else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        let win = SettingsWin {
            hwnd,
            gfx,
            scale,
            dirty: true,
            locating: false,
            section: 0,
            sfade: Spring::new(1.0, 0.002),
            side_y: Spring::new(0.0, 0.05),
            scroll: Spring::new(0.0, 0.2),
            hits: Vec::new(),
            hot: None,
            press: None,
            tracking: false,
            hover: HashMap::new(),
            knobs: HashMap::new(),
            edit: None,
            last: Instant::now(),
        };
        crate::with_app_pub(|a| a.settings_win = Some(win));
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_CLOSE {
        crate::with_app_pub(|a| {
            commit_edit(a);
            a.settings_win = None;
        });
    }
    if msg == WM_DESTROY {
        return LRESULT(0); // the island keeps running
    }
    if let Some(Some(r)) = crate::with_app_pub(|a| handle(a, msg, wp, lp)) {
        return r;
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

// ---------------- model ----------------

fn rows(a: &App, section: u8) -> Vec<Row> {
    use Row::*;
    match section {
        0 => vec![
            Toggle(Key::Autostart, "Start with Windows", "Launch Islet when you sign in"),
            Toggle(Key::TrayIcon, "Icon in the notification area", "Click for Settings, right-click for the menu"),
            Step(Key::Display, "Display", "Which screen the island lives on"),
            Toggle(Key::HideFs, "Step aside for full-screen apps", "Games, videos and presentations"),
            Toggle(Key::Hotkey, "Keyboard shortcut", "Ctrl + Alt + N opens and closes the island"),
            Step(Key::HoverDelay, "Open delay", "How long to hover before it opens"),
            Step(Key::CloseDelay, "Close delay", "Grace period after the cursor leaves"),
            Toggle(Key::ShowClock, "Clock in the notch", "Time and battery while nothing else is showing"),
            Toggle(Key::Minimal, "Minimal notch", "A slim bar when idle, for screens with thick bezels"),
            Toggle(Key::Ocr, "Copy text from screen", "Ctrl + Alt + T, then drag over any text (offline)"),
        ],
        1 => vec![
            Toggle(Key::Glass, "Frosted glass", "The open island blurs what is behind it"),
            Toggle(Key::Floating, "Floating style", "The island floats just below the top edge"),
            Toggle(Key::MirrorButton, "Camera mirror button", "A quick look at yourself from the notch; the camera runs only while it's open"),
            Toggle(Key::Waveform, "Animated waveform", "Live equaliser while music plays"),
            Toggle(Key::Companion, "Resting companion", "Eyes appear when idle, doze off and wave hello"),
            Toggle(Key::PrivacyDots, "Camera & microphone dots", "Green/orange dot while an app uses them"),
            Button(Key::PreviewCompanion, "Preview the companion", "Eyes, a blink, dozing off, then waving hello", "Preview"),
        ],
        2 => vec![
            Toggle(Key::Lyrics, "Synced lyrics", "Fetched from lrclib.net (artist, title, duration only)"),
            Toggle(Key::LyricsCompact, "Lyrics in the collapsed notch", "The sung line follows the music"),
            Toggle(Key::TrackPeek, "Track change peek", "A short pill when a new song starts"),
            Button(Key::PreviewLyrics, "Preview lyrics", "A 12-second demo of the sung line in the collapsed notch", "Play"),
        ],
        3 => vec![
            Toggle(Key::Notifications, "Notification pill & Today", "A short pill when a message arrives"),
            Toggle(Key::Peeks, "System peeks", "Volume, brightness, battery, Wi-Fi, devices, keys"),
            Toggle(Key::HideOsd, "Hide Windows volume flyout", "Islet's overlay replaces it"),
            Toggle(Key::Clipboard, "Clipboard history", "Kept in memory only; skips password managers"),
            Button(Key::PreviewCharging, "Preview charging animation", "The peek you see when the charger goes in", "Preview"),
            Button(Key::PreviewPeeks, "Preview every peek", "Volume, brightness, keys, battery, Wi-Fi, devices, reminders…", "Play"),
        ],
        4 => vec![
            Step(Key::FocusMin, "Focus length", ""),
            Step(Key::ShortMin, "Short break", ""),
            Step(Key::LongMin, "Long break", ""),
            Step(Key::Rounds, "Rounds before a long break", ""),
        ],
        5 => vec![
            Step(Key::WaterGoal, "Daily goal", ""),
            Step(Key::WaterSip, "Glass size", "The quick-add button"),
            Step(Key::WaterBottle, "Bottle size", ""),
            Toggle(Key::WaterRemind, "Reminders", "A gentle tap when it's time to drink"),
            Step(Key::WaterEvery, "Remind every", ""),
            Step(Key::WaterFrom, "From", ""),
            Step(Key::WaterUntil, "Until", ""),
        ],
        6 => {
            let mut v = vec![
                Toggle(Key::PrayerOn, "Prayer times", "Adds the prayer page; calculated on your PC"),
                Location,
                Step(Key::Method, "Calculation method", ""),
                Step(Key::Asr, "Asr", "Hanafi uses the later shadow length"),
                Toggle(Key::PrayerRemind, "Reminders", ""),
                Step(Key::PrayerBefore, "Remind before", ""),
                Toggle(Key::PrayerPause, "Pause music at prayer time", ""),
            ];
            let now = now_ms();
            if let Some(t) = a.prayer_times(now) {
                let parts: Vec<String> = [0usize, 2, 3, 4, 5].iter().filter_map(|&i| t.0[i].map(|h| format!("{} {}", prayer::NAMES[i], prayer::hm(h)))).collect();
                v.push(Info(format!("Today: {}", parts.join(" · "))));
            }
            v
        }
        7 => vec![
            Step(Key::Slot0, "Left widget", ""),
            Step(Key::Slot1, "Right widget", ""),
            Search(Key::ClockSearch, "World clock", "Search any city or time zone"),
            Search(Key::CdSearch, "Countdown", "Pick an event or type your own"),
            Step(Key::CdDay, "Countdown date", "Day by day"),
            Step(Key::CdMonth, "Move by month", ""),
        ],
        8 => {
            let mut v = vec![
                Toggle(Key::Share, "Share with your phone", "Shelf and clipboard in your phone's browser — no app"),
                Button(Key::ShareReset, "Reset pairing", "Unpairs every phone; scan the new QR to pair again", "Reset"),
            ];
            if a.share_url.is_some() {
                v.push(Button(Key::ShareShortcuts, "iPhone Shortcuts", "Copies the address and key your Shortcuts use (see the README)", "Copy"));
            }
            v.push(Info(match &a.share_url {
                Some(u) => format!("Serving on {} — QR under Shelf → Phone. Saves to Downloads\\Islet.", u.trim_start_matches("http://").split('/').next().unwrap_or("")),
                None if a.store.settings.share => "Couldn't start: no network, or ports 47800–47809 are busy.".into(),
                None => "Off. Only phones that scanned the QR can connect, on your local network.".into(),
            }));
            if a.store.settings.smb_on {
                let ip = crate::share::lan_ip().map_or_else(|| "this-pc".to_string(), |i| i.to_string());
                v.push(Info(format!("iPhone Files → Connect to Server → smb://{ip} · name {}", crate::smb::USER)));
                v.push(Button(Key::SmbCopy, "iPhone folder password", "Inbox → shelf; Outbox → iPhone", "Copy"));
                v.push(Button(Key::SmbRemove, "Remove the iPhone folder", "Removes the account and share; files stay", "Remove"));
            } else {
                v.push(Button(Key::SmbSetup, "iPhone folder (no app)", "Files on iPhone connects to this PC. Asks for administrator once", "Set up"));
            }
            v.push(Toggle(Key::QsEnabled, "Quick Share (Android, no app)", "Send and receive with Android's own share sheet. Same Wi-Fi"));
            if a.store.settings.qs_enabled {
                v.push(Toggle(Key::QsVisible, "Visible to nearby phones", "Every transfer asks first, with a code to check"));
                if a.store.settings.qs_visible {
                    v.push(Toggle(Key::QsPublic, "Also on Public networks", "Off: hidden on networks Windows calls Public (cafés, airports)"));
                    if crate::quickshare::hidden_by_public() {
                        v.push(Info("Hidden now: Windows calls this network Public. If it's your home network, make it Private in Windows Settings → Network, or turn on the switch above.".into()));
                    }
                }
                v.push(Info("To send: drag files onto the notch → Send to phone, or right-click a shelf file".into()));
                let on = crate::sys::send_to_installed();
                v.push(Button(Key::QsSendTo, "Explorer's Send to menu", "Right-click any file → Send to → Quick Share (Islet)", if on { "Remove" } else { "Add" }));
            }
            v.push(Toggle(Key::LsEnabled, "Nearby sharing (LocalSend)", "Files, photos and text both ways with the free LocalSend app"));
            if a.store.settings.ls_enabled {
                let found: Vec<String> = a.ls_devices.iter().map(|d| d.alias.clone()).collect();
                v.push(Info(if found.is_empty() {
                    "Open LocalSend on your phone (same Wi-Fi) and it finds this PC. To send, right-click a shelf file or clip.".into()
                } else {
                    format!("Found {}. Right-click a shelf file or clip → Send to…", found.join(", "))
                }));
                if !a.store.settings.ls_trusted.is_empty() {
                    v.push(Button(Key::LsForget, "Trusted phones", "They send without asking", "Forget all"));
                }
            }
            v.push(Button(Key::KdePairQr, "Pair an Android phone", "Islet Companion: clipboard, notifications, files. Shows a QR", "Show QR"));
            v.push(Toggle(Key::KdeEnabled, "Android link", "Islet Companion or KDE Connect; clipboard syncs by itself"));
            if a.store.settings.kde_enabled {
                v.push(Toggle(Key::PhoneScreens, "Send screenshots to your phone", "New screenshots on this PC go to paired Android phones"));
                v.push(Toggle(Key::PhoneClipPeek, "Show clipboard syncs in the notch", "Off: copies sync quietly in the background"));
                v.push(Button(Key::KdeAlwaysOn, "Always-on phone clipboard", "Every copy on the phone, even with Islet closed. Plug it in by USB once", "Enable"));
                if !a.store.settings.kde_paired.is_empty() {
                    let names: Vec<String> = a.store.settings.kde_paired.iter().map(|p| {
                        let on = a.kde_phones.iter().any(|c| c.id == p[0]);
                        format!("{}{}", p[1], if on { " (connected)" } else { " (not connected)" })
                    }).collect();
                    v.push(Info(format!("Paired: {}.", names.join(", "))));
                    v.push(Button(Key::KdeForget, "Paired phones", "Unpair to stop syncing", "Unpair all"));
                }
            }
            v
        }
        9 => a.store.settings.page_order.iter().map(|&i| Page(i)).collect(),
        11 => vec![
            Text(Key::IcsUrl, "Calendar link", "Secret iCal address (Google, Outlook, iCloud)"),
            Step(Key::CalRemind, "Remind before", "A tap before each event starts"),
            Button(Key::CalRefresh, "Refresh now", "Reloads every 15 minutes on its own", "Refresh"),
            Info(if a.cal_status.is_empty() { "Events show in To-do with their times. Works with Google, Outlook and iCloud links.".into() } else { a.cal_status.clone() }),
        ],
        10 => vec![
            Toggle(Key::AskHotkey, "Ask bar", "Ctrl + Alt + Space · math and currency work offline"),
            Step(Key::AiProvider, "Default AI", "Click the chip in the Ask bar to switch"),
            Text(Key::AiKey, "Gemini key", "aistudio.google.com · stored encrypted"),
            Text(Key::OpenAiKey, "ChatGPT key", "platform.openai.com · stored encrypted"),
            Text(Key::ClaudeKey, "Claude key", "console.anthropic.com · stored encrypted"),
            Text(Key::AiModel, "Model", "For the default AI"),
            Text(Key::TranslateTo, "Translate into", "Empty = your Windows language"),
            Info(if !a.ask.key_check.is_empty() {
                a.ask.key_check.clone()
            } else if a.providers_with_keys().is_empty() {
                "No key: Ask still does math (12*4=) and currency (100usd to idr=). Tab switches to Translate.".into()
            } else {
                format!("Keys saved for {}, encrypted for your Windows account.", a.providers_with_keys().iter().map(|p| p.name()).collect::<Vec<_>>().join(", "))
            }),
        ],
        _ => vec![
            Info(format!("Islet {} — native, open-source Dynamic Island for Windows", env!("CARGO_PKG_VERSION"))),
            Info("Runs on your PC. Network only for what you use: lyrics, weather, currency, Ask (your key), calendar, phone sharing.".into()),
            Info("Idle cost: zero CPU — Islet only draws while something moves.".into()),
            Button(Key::DataFolder, "Data folder", "%APPDATA%\\Islet\\state.json", "Open"),
        ],
    }
}

fn flag(a: &mut App, k: Key) -> Option<&mut bool> {
    let s = &mut a.store;
    Some(match k {
        Key::HideFs => &mut s.settings.hide_fullscreen,
        Key::ShowClock => &mut s.settings.show_clock,
        Key::Minimal => &mut s.settings.minimal,
        Key::TrayIcon => &mut s.settings.tray_icon,
        Key::Ocr => &mut s.settings.ocr,
        Key::MirrorButton => &mut s.settings.mirror_button,
        Key::LsEnabled => &mut s.settings.ls_enabled,
        Key::KdeEnabled => &mut s.settings.kde_enabled,
        Key::PhoneClipPeek => &mut s.settings.phone_clip_peek,
        Key::PhoneScreens => &mut s.settings.phone_screens,
        Key::QsEnabled => &mut s.settings.qs_enabled,
        Key::QsVisible => &mut s.settings.qs_visible,
        Key::QsPublic => &mut s.settings.qs_public,
        Key::AskHotkey => &mut s.settings.ask_hotkey,
        Key::Floating => &mut s.settings.floating,
        Key::Page(i) => s.settings.page_show.get_mut(i as usize)?,
        Key::Share => &mut s.settings.share,
        Key::Hotkey => &mut s.settings.hotkey,
        Key::Glass => &mut s.settings.glass,
        Key::Waveform => &mut s.settings.live_waveform,
        Key::Companion => &mut s.settings.companion,
        Key::PrivacyDots => &mut s.settings.privacy_dots,
        Key::Lyrics => &mut s.settings.lyrics,
        Key::LyricsCompact => &mut s.settings.lyrics_compact,
        Key::TrackPeek => &mut s.settings.track_peek,
        Key::Notifications => &mut s.settings.notifications,
        Key::Peeks => &mut s.settings.peeks,
        Key::HideOsd => &mut s.settings.hide_native_osd,
        Key::Clipboard => &mut s.settings.clipboard_history,
        Key::WaterRemind => &mut s.water.reminders,
        Key::PrayerOn => &mut s.prayer.enabled,
        Key::PrayerRemind => &mut s.prayer.remind,
        Key::PrayerPause => &mut s.prayer.pause_media,
        _ => return None,
    })
}

fn is_on(a: &mut App, k: Key) -> bool {
    if k == Key::Autostart {
        return sys::autostart();
    }
    flag(a, k).map(|f| *f).unwrap_or(false)
}

fn stepi(v: &mut u32, d: i8, step: u32, lo: u32, hi: u32) {
    let n = *v as i64 + d as i64 * step as i64;
    *v = n.clamp(lo.min(hi) as i64, hi as i64) as u32;
}

fn step(a: &mut App, k: Key, d: i8) {
    let s = &mut a.store;
    match k {
        Key::Display => {
            let n = sys::monitors().len().max(1) as i64;
            s.settings.display = (s.settings.display as i64 + d as i64).rem_euclid(n) as u32;
        }
        Key::HoverDelay => stepi(&mut s.settings.hover_delay_ms, d, 10, 0, 600),
        Key::AiProvider => s.settings.ask_provider = (s.settings.ask_provider as i64 + d as i64).rem_euclid(3) as u8,
        Key::CalRemind => stepi(&mut s.settings.cal_remind_min, d, 5, 0, 60),
        Key::Page(i) => {
            let o = &mut s.settings.page_order;
            if let Some(at) = o.iter().position(|&x| x == i) {
                let to = at as i64 + d as i64;
                if (0..o.len() as i64).contains(&to) {
                    o.swap(at, to as usize);
                }
            }
        }
        Key::CloseDelay => stepi(&mut s.settings.close_delay_ms, d, 20, 60, 1500),
        Key::FocusMin => stepi(&mut s.focus.focus_min, d, 5, 5, 120),
        Key::ShortMin => stepi(&mut s.focus.short_min, d, 1, 1, 30),
        Key::LongMin => stepi(&mut s.focus.long_min, d, 5, 5, 60),
        Key::Rounds => stepi(&mut s.focus.rounds, d, 1, 1, 8),
        Key::WaterGoal => stepi(&mut s.water.goal_ml, d, 250, 500, 6000),
        Key::WaterSip => stepi(&mut s.water.sip_ml, d, 50, 50, 1000),
        Key::WaterBottle => stepi(&mut s.water.bottle_ml, d, 50, 100, 2000),
        Key::WaterEvery => stepi(&mut s.water.every_min, d, 15, 15, 240),
        Key::WaterFrom => {
            let mut v = s.water.start_hour as u32;
            stepi(&mut v, d, 1, 0, (s.water.end_hour as u32).saturating_sub(1));
            s.water.start_hour = v as u16;
        }
        Key::WaterUntil => {
            let mut v = s.water.end_hour as u32;
            stepi(&mut v, d, 1, s.water.start_hour as u32 + 1, 24);
            s.water.end_hour = v as u16;
        }
        Key::Method => {
            let i = METHODS.iter().position(|m| *m == s.prayer.method).unwrap_or(0) as i64;
            s.prayer.method = METHODS[(i + d as i64).rem_euclid(METHODS.len() as i64) as usize];
        }
        Key::Asr => s.prayer.hanafi = !s.prayer.hanafi,
        Key::PrayerBefore => stepi(&mut s.prayer.before_min, d, 5, 0, 60),
        Key::Slot0 | Key::Slot1 => {
            let slot = &mut s.widgets.slots[(k == Key::Slot1) as usize];
            let i = WIDGETS.iter().position(|w| w == slot).unwrap_or(0) as i64;
            *slot = WIDGETS[(i + d as i64).rem_euclid(WIDGETS.len() as i64) as usize];
        }
        Key::CdDay | Key::CdMonth => {
            let (y, m, dd) = store::parse_date(&s.widgets.countdown_date).unwrap_or((2027, 1, 1));
            let (y, m, dd) = if k == Key::CdDay {
                store::civil_from_days(store::days_from_civil(y, m, dd) + d as i64)
            } else {
                store::add_months(y, m, dd, d as i64)
            };
            s.widgets.countdown_date = store::fmt_date(y, m, dd);
        }
        _ => {}
    }
}

fn value(a: &App, k: Key) -> String {
    let s = &a.store;
    match k {
        Key::Display => {
            let n = sys::monitors().len();
            if s.settings.display == 0 { "Primary".into() } else { format!("Display {} of {n}", s.settings.display + 1) }
        }
        Key::HoverDelay => format!("{} ms", s.settings.hover_delay_ms),
        Key::CloseDelay => format!("{} ms", s.settings.close_delay_ms),
        Key::FocusMin => format!("{} min", s.focus.focus_min),
        Key::ShortMin => format!("{} min", s.focus.short_min),
        Key::LongMin => format!("{} min", s.focus.long_min),
        Key::Rounds => format!("{}", s.focus.rounds),
        Key::WaterGoal => format!("{:.2} L", s.water.goal_ml as f32 / 1000.0),
        Key::WaterSip => format!("{} ml", s.water.sip_ml),
        Key::WaterBottle => format!("{} ml", s.water.bottle_ml),
        Key::WaterEvery => format!("{} min", s.water.every_min),
        Key::WaterFrom => format!("{:02}:00", s.water.start_hour),
        Key::WaterUntil => format!("{:02}:00", s.water.end_hour),
        Key::Method => s.prayer.method.label().into(),
        Key::Asr => if s.prayer.hanafi { "Hanafi" } else { "Standard" }.into(),
        Key::PrayerBefore => if s.prayer.before_min == 0 { "At the time".into() } else { format!("{} min", s.prayer.before_min) },
        Key::Slot0 => s.widgets.slots[0].label().into(),
        Key::Slot1 => s.widgets.slots[1].label().into(),
        Key::AiKey | Key::OpenAiKey | Key::ClaudeKey => {
            let enc = match k {
                Key::AiKey => &s.settings.ai_key,
                Key::OpenAiKey => &s.settings.openai_key,
                _ => &s.settings.claude_key,
            };
            match sys::unprotect(enc) {
                Some(k) if k.len() > 4 => format!("•••• {}", &k[k.len() - 4..]),
                _ => String::new(),
            }
        }
        Key::AiProvider => crate::ask::Provider::from_index(s.settings.ask_provider).name().to_string(),
        Key::AiModel => a.provider_cfg(crate::ask::Provider::from_index(s.settings.ask_provider)).1.to_string(),
        Key::IcsUrl => match sys::unprotect(&s.settings.ics_url) {
            Some(u) => {
                let host = u.split("://").nth(1).unwrap_or(&u).split('/').next().unwrap_or("").to_string();
                format!("{host} · ••••")
            }
            None => String::new(),
        },
        Key::CalRemind => if s.settings.cal_remind_min == 0 { "Off".into() } else { format!("{} min", s.settings.cal_remind_min) },
        Key::TranslateTo => s.settings.translate_to.clone(),
        Key::ClockSearch => {
            let off = sys::zone_offset_min(&s.widgets.clock_tz, now_ms()).unwrap_or(s.widgets.clock_offset_min);
            format!("{} · {}", s.widgets.clock_city, sys::offset_label(off))
        }
        Key::CdSearch => s.widgets.countdown_title.clone(),
        Key::CdDay | Key::CdMonth => match store::parse_date(&s.widgets.countdown_date) {
            Some((y, m, d)) => {
                const MON: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
                const DOW: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
                if k == Key::CdDay {
                    format!("{}, {} {} {}", DOW[store::days_from_civil(y, m, d).rem_euclid(7) as usize], d, MON[(m - 1) as usize], y)
                } else {
                    format!("{} {}", MON[(m - 1) as usize], y)
                }
            }
            None => "—".into(),
        },
        Key::Lat => if s.prayer.located() { format!("{:.4}", s.prayer.lat) } else { String::new() },
        Key::Lng => if s.prayer.located() { format!("{:.4}", s.prayer.lng) } else { String::new() },
        _ => String::new(),
    }
}

/// Validate and store a text field. Returns false (and keeps the old value) if invalid.
fn set_text(a: &mut App, k: Key, t: &str) -> bool {
    let t = t.trim();
    let s = &mut a.store;
    match k {
        Key::AiKey | Key::OpenAiKey | Key::ClaudeKey => {
            let (slot, p) = match k {
                Key::AiKey => (&mut s.settings.ai_key, crate::ask::Provider::Gemini),
                Key::OpenAiKey => (&mut s.settings.openai_key, crate::ask::Provider::OpenAi),
                _ => (&mut s.settings.claude_key, crate::ask::Provider::Claude),
            };
            *slot = sys::protect(t);
            a.ask.key_check = if t.is_empty() { String::new() } else { format!("Checking the {} key…", p.name()) };
            if !t.is_empty() {
                // A first key also becomes the default AI.
                if a.providers_with_keys().len() == 1 {
                    a.store.settings.ask_provider = p.index();
                }
                crate::ask::check_key(p, t.to_string());
            }
        }
        Key::IcsUrl => {
            let local = t.starts_with("http://localhost") || t.starts_with("http://127.0.0.1"); // self-hosted on this PC
            let ok = t.is_empty() || ((t.starts_with("https://") || t.starts_with("webcal://") || local) && !t.contains(char::is_whitespace));
            if !ok {
                return false;
            }
            s.settings.ics_url = sys::protect(t);
        }
        Key::AiModel => {
            if !t.chars().all(|c| c.is_ascii_alphanumeric() || "-._".contains(c)) {
                return false;
            }
            let p = crate::ask::Provider::from_index(s.settings.ask_provider);
            let v = if t.is_empty() { p.default_model().to_string() } else { t.to_string() };
            match p {
                crate::ask::Provider::Gemini => s.settings.ai_model = v,
                crate::ask::Provider::OpenAi => s.settings.openai_model = v,
                crate::ask::Provider::Claude => s.settings.claude_model = v,
            }
        }
        Key::TranslateTo => s.settings.translate_to = t.chars().take(40).collect(),
        Key::Lat => match t.parse::<f64>() {
            Ok(v) if (-90.0..=90.0).contains(&v) => s.prayer.lat = v,
            _ => return false,
        },
        Key::Lng => match t.parse::<f64>() {
            Ok(v) if (-180.0..=180.0).contains(&v) => s.prayer.lng = v,
            _ => return false,
        },
        _ => return false,
    }
    true
}

fn commit_edit(a: &mut App) {
    let Some((k, ed)) = a.settings_win.as_mut().and_then(|s| s.edit.take()) else { return };
    let text: String = ed.text.iter().collect();
    if matches!(k, Key::ClockSearch | Key::CdSearch) {
        return; // search fields only change on a pick (Enter = top pick, handled in WM_CHAR)
    }
    if set_text(a, k, &text) {
        a.apply_settings();
    }
}

fn act(a: &mut App, p: SAct) {
    match p {
        SAct::Section(i) => {
            commit_edit(a);
            if let Some(s) = &mut a.settings_win {
                if s.section != i {
                    s.section = i;
                    s.sfade.snap(0.0);
                    s.sfade.to(1.0, anim::SLOW_FADE);
                    s.side_y.to(i as f32, anim::BOUNCY);
                    s.scroll.snap(0.0);
                }
            }
        }
        SAct::Toggle(Key::Autostart) => sys::set_autostart(!sys::autostart()),
        SAct::Toggle(k) => {
            if let Some(f) = flag(a, k) {
                *f = !*f;
            }
            a.apply_settings();
        }
        SAct::Step(k, d) => {
            step(a, k, d);
            a.apply_settings();
        }
        SAct::Pick(k, i) => {
            let q: String = a.settings_win.as_ref().and_then(|s| s.edit.as_ref()).map(|e| e.1.text.iter().collect()).unwrap_or_default();
            apply_pick(a, k, &q, i as usize);
            if let Some(s) = &mut a.settings_win {
                s.edit = None;
            }
            a.apply_settings();
        }
        SAct::Field(k) => {
            commit_edit(a);
            // Search fields start empty: you type to search.
            // Search fields and the API key start empty (the key is never shown back).
            let text: Vec<char> = if matches!(k, Key::ClockSearch | Key::CdSearch | Key::AiKey | Key::OpenAiKey | Key::ClaudeKey | Key::IcsUrl) { Vec::new() } else { value(a, k).chars().collect() };
            if let Some(s) = &mut a.settings_win {
                let cursor = text.len();
                s.edit = Some((k, Editor { text, cursor, focused: true, ..Default::default() }));
            }
        }
        SAct::Button(Key::Locate) => {
            if let Some(s) = &mut a.settings_win {
                s.locating = true;
            }
            sys::locate();
        }
        SAct::Button(Key::DataFolder) => a.menu(5),
        SAct::Button(Key::PreviewCompanion) => a.preview_companion(),
        SAct::Button(Key::PreviewCharging) => a.preview_charging(),
        SAct::Button(Key::PreviewPeeks) => a.preview_peeks(),
        SAct::Button(Key::ShareReset) => a.reset_pairing(),
        SAct::Button(Key::ShareShortcuts) => a.copy_shortcut_setup(),
        SAct::Button(Key::SmbSetup) => a.smb_setup(),
        SAct::Button(Key::QsSendTo) => {
            crate::sys::toggle_send_to();
        }
        SAct::Button(Key::SmbCopy) => a.copy_smb_password(),
        SAct::Button(Key::SmbRemove) => crate::smb::remove(),
        SAct::Button(Key::KdePairQr) => a.open_pair(),
        SAct::Button(Key::KdeAlwaysOn) => crate::kdeconnect::grant_always_on(),
        SAct::Button(Key::KdeForget) => {
            crate::kdeconnect::unpair_all();
            a.store.settings.kde_paired.clear();
            a.store.save();
            a.apply_settings();
        }
        SAct::Button(Key::LsForget) => {
            a.store.settings.ls_trusted.clear();
            a.store.save();
            a.apply_settings();
        }
        SAct::Button(Key::CalRefresh) => a.reload_calendar(),
        SAct::Button(Key::PreviewLyrics) => {
            a.preview_lyrics();
        }
        SAct::Button(_) => {}
    }
    if let Some(s) = &mut a.settings_win {
        s.dirty = true;
    }
}

// ---------------- input ----------------

fn handle(a: &mut App, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    if msg == WM_MOUSEWHEEL {
        let n = rows(a, a.settings_win.as_ref()?.section).len() as f32;
        let s = a.settings_win.as_mut()?;
        let max = (80.0 + n * ROW + 28.0 - H).max(0.0);
        let notches = (wp.0 >> 16) as u16 as i16 as f32 / 120.0;
        let t = (s.scroll.target - notches * 80.0).clamp(0.0, max);
        s.scroll.to(t, anim::SCROLL);
        s.dirty = true;
        return Some(LRESULT(0));
    }
    let s = a.settings_win.as_mut()?;
    let x = (lp.0 & 0xffff) as i16 as f32 / s.scale;
    let y = ((lp.0 >> 16) & 0xffff) as i16 as f32 / s.scale;
    let hit = |s: &SettingsWin, x: f32, y: f32| s.hits.iter().rev().find(|(r, _)| x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3]).map(|h| h.1);
    match msg {
        WM_MOUSEMOVE => {
            if !s.tracking {
                let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: s.hwnd, dwHoverTime: 0 };
                unsafe {
                    let _ = TrackMouseEvent(&mut t);
                }
                s.tracking = true;
            }
            let h = hit(s, x, y);
            if h != s.hot {
                s.hot = h;
                s.dirty = true;
            }
        }
        WM_MOUSELEAVE => {
            s.tracking = false;
            s.hot = None;
            s.dirty = true;
        }
        WM_SETCURSOR if (lp.0 & 0xffff) as u32 == HTCLIENT => {
            let cur = if matches!(s.hot, Some(SAct::Field(_))) { IDC_IBEAM } else if s.hot.is_some() { IDC_HAND } else { IDC_ARROW };
            unsafe {
                SetCursor(LoadCursorW(None, cur).ok());
            }
            return Some(LRESULT(1));
        }
        WM_LBUTTONDOWN => {
            s.press = hit(s, x, y);
            s.dirty = true;
            let hwnd = s.hwnd;
            if !matches!(s.press, Some(SAct::Field(_)) | Some(SAct::Pick(..))) {
                commit_edit(a);
            }
            unsafe {
                SetCapture(hwnd);
            }
        }
        WM_LBUTTONUP => {
            unsafe {
                let _ = ReleaseCapture();
            }
            let p = s.press.take();
            let now = hit(s, x, y);
            s.dirty = true;
            if let Some(p) = p.filter(|p| Some(*p) == now) {
                act(a, p);
            }
        }
        WM_CHAR => {
            let Some((k, ed)) = s.edit.as_mut() else { return None };
            let _ = k;
            let c = char::from_u32(wp.0 as u32);
            if ed.focused && matches!(c, Some(ch) if ch == '\u{8}' || !ch.is_control()) {
                ed.text.clear(); // select-all replace
                ed.cursor = 0;
                ed.focused = false;
                if c == Some('\u{8}') {
                    s.dirty = true;
                    return Some(LRESULT(0));
                }
            }
            match c {
                Some('\r') if matches!(k, Key::ClockSearch | Key::CdSearch) => {
                    let (k, q) = (*k, ed.text.iter().collect::<String>());
                    act(a, SAct::Pick(k, 0));
                    let _ = q;
                }
                Some('\r') | Some('\t') => commit_edit(a),
                Some('\u{1b}') => s.edit = None,
                Some('\u{8}') => {
                    if ed.cursor > 0 {
                        ed.cursor -= 1;
                        ed.text.remove(ed.cursor);
                    }
                }
                Some(c) if !c.is_control() && ed.text.len() < 40 => {
                    ed.text.insert(ed.cursor, c);
                    ed.cursor += 1;
                }
                _ => {}
            }
            if let Some(s) = &mut a.settings_win {
                s.dirty = true;
            }
        }
        WM_KEYDOWN => {
            let Some((_, ed)) = s.edit.as_mut() else { return None };
            ed.focused = false; // any caret movement drops the select-all
            match VIRTUAL_KEY(wp.0 as u16) {
                VK_LEFT => ed.cursor = ed.cursor.saturating_sub(1),
                VK_RIGHT => ed.cursor = (ed.cursor + 1).min(ed.text.len()),
                VK_HOME => ed.cursor = 0,
                VK_END => ed.cursor = ed.text.len(),
                VK_DELETE if ed.cursor < ed.text.len() => {
                    ed.text.remove(ed.cursor);
                }
                _ => return None,
            }
            s.dirty = true;
        }
        WM_DPICHANGED => {
            let r = unsafe { &*(lp.0 as *const RECT) };
            s.scale = (wp.0 & 0xffff) as f32 / 96.0;
            unsafe {
                let _ = SetWindowPos(s.hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            let _ = s.gfx.resize((W * s.scale) as u32, (H * s.scale) as u32);
            s.dirty = true;
        }
        WM_ACTIVATE if (wp.0 & 0xffff) as u32 == WA_INACTIVE => {
            commit_edit(a);
            return None;
        }
        _ => return None,
    }
    Some(LRESULT(0))
}

// ---------------- frame ----------------

pub fn needs_frame(a: &App) -> bool {
    a.settings_win.as_ref().is_some_and(|s| {
        s.dirty || !s.sfade.settled() || !s.side_y.settled() || !s.scroll.settled() || s.hover.values().any(|h| !h.settled()) || s.knobs.values().any(|k| !k.settled())
    })
}

pub fn frame(a: &mut App, _dt: f32) {
    if !needs_frame(a) {
        return;
    }
    // Knob targets follow the stored values (also when changed elsewhere).
    let keys: Vec<Key> = a.settings_win.as_ref().map(|s| s.knobs.keys().copied().collect()).unwrap_or_default();
    let vals: Vec<(Key, bool)> = keys.into_iter().map(|k| (k, is_on(a, k))).collect();
    let Some(s) = a.settings_win.as_mut() else { return };
    let dt = s.last.elapsed().as_secs_f32().min(1.0 / 30.0);
    s.last = Instant::now();
    for (k, on) in vals {
        if let Some(sp) = s.knobs.get_mut(&k) {
            sp.to(on as u8 as f32, anim::BOUNCY);
        }
    }
    let hot = s.hot;
    for (act, sp) in s.hover.iter_mut() {
        sp.to((Some(*act) == hot) as u8 as f32, if Some(*act) == hot { anim::INTERACTIVE } else { anim::spring(0.3, 0.0) });
    }
    if let Some(h) = hot {
        s.hover.entry(h).or_insert_with(|| Spring::new(0.0, 0.002)).to(1.0, anim::INTERACTIVE);
    }
    for sp in s.hover.values_mut().chain(s.knobs.values_mut()) {
        sp.step(dt);
    }
    s.sfade.step(dt);
    s.side_y.step(dt);
    s.scroll.step(dt);
    s.dirty = false;
    let mut hits = std::mem::take(&mut s.hits);
    hits.clear();
    let knob_keys = draw(a, &mut hits);
    if let Some(s) = a.settings_win.as_mut() {
        s.hits = hits;
        for (k, on) in knob_keys {
            s.knobs.entry(k).or_insert_with(|| Spring::new(on as u8 as f32, 0.002));
        }
    }
}

// ---------------- drawing ----------------

/// Returns the toggles that were drawn (so their knob springs exist next frame).
fn draw(a: &mut App, hits: &mut Vec<([f32; 4], SAct)>) -> Vec<(Key, bool)> {
    let section = a.settings_win.as_ref().map(|s| s.section).unwrap_or(0);
    let rows = rows(a, section);
    let toggles: Vec<(Key, bool)> = rows
        .iter()
        .filter_map(|r| match r {
            Row::Toggle(k, ..) => Some(*k),
            Row::Page(i) => Some(Key::Page(*i)),
            _ => None,
        })
        .map(|k| (k, is_on(a, k)))
        .collect();
    let a: &App = a;
    let Some(s) = a.settings_win.as_ref() else { return toggles };
    let g = &s.gfx;
    if !g.begin(s.scale) {
        return toggles;
    }
    let sc = s.scale;
    if let Some(geo) = g
        .geometry(|k| unsafe {
            k.BeginFigure(v2(0.0, 0.0), D2D1_FIGURE_BEGIN_FILLED);
            k.AddLine(v2(W * sc, 0.0));
            k.AddLine(v2(W * sc, H * sc));
            k.AddLine(v2(0.0, H * sc));
            k.EndFigure(D2D1_FIGURE_END_CLOSED);
        })
        .and_then(|p| windows::core::Interface::cast::<ID2D1Geometry>(&p).ok())
    {
        // Light smoke over Mica for contrast (also the fallback where Mica is unavailable).
        let _ = g.set_shape(&geo, [0.07, 0.07, 0.08, 0.55], 0.0);
    }
    let hov = |a: SAct| s.hover.get(&a).map_or(0.0, |h| h.value);
    let pressed = |a: SAct| s.press == Some(a);
    let mut hit = |r: [f32; 4], act: SAct| hits.push((r, act));

    // ----- sidebar -----
    g.fill_rect(0.0, 0.0, SIDE, H, hex(0xFFFFFF, 0.035));
    g.text("Islet", 26.0, 20.0, 160.0, 32.0, 24.0, BOLD, Align::Left, WHITE);
    g.text("Settings", 26.0, 50.0, 160.0, 20.0, 13.0, MEDIUM, Align::Left, DIM);
    let y0 = 92.0;
    g.fill_rrect(12.0, y0 + s.side_y.value * 40.0, SIDE - 24.0, 36.0, 10.0, hex(0xFFFFFF, 0.11));
    for (i, name) in SECTIONS.iter().enumerate() {
        let act = SAct::Section(i as u8);
        let y = y0 + i as f32 * 40.0;
        let h = hov(act);
        if h > 0.01 && s.section != i as u8 {
            g.fill_rrect(12.0, y, SIDE - 24.0, 36.0, 10.0, hex(0xFFFFFF, 0.05 * h));
        }
        let c = if s.section == i as u8 { WHITE } else { hex(0xFFFFFF, 0.72) };
        let (cx, cy) = (38.0, y + 18.0);
        match i {
            0 => g.icon('\u{E713}', cx, cy, 14.0, c),
            1 => g.icon('\u{E790}', cx, cy, 14.0, c),
            2 => g.icon('\u{E8D6}', cx, cy, 14.0, c),
            3 => g.icon('\u{EA8F}', cx, cy, 14.0, c),
            4 => g.icon('\u{E916}', cx, cy, 14.0, c),
            5 => crate::ui::drop_icon(g, cx, cy, 7.0, c),
            6 => g.icon('\u{E708}', cx, cy, 14.0, c),
            7 => g.icon('\u{ECA5}', cx, cy, 14.0, c),
            8 => g.icon('\u{E8EA}', cx, cy, 14.0, c),
            9 => g.icon('\u{E8FD}', cx, cy, 14.0, c),
            10 => g.icon('\u{E8F2}', cx, cy, 14.0, c),
            11 => g.icon('\u{E787}', cx, cy, 14.0, c),
            _ => g.icon('\u{E946}', cx, cy, 14.0, c),
        }
        g.text(name, 58.0, y, SIDE - 70.0, 36.0, 14.0, if s.section == i as u8 { SEMIBOLD } else { MEDIUM }, Align::Left, c);
        hit([12.0, y, SIDE - 24.0, 36.0], act);
    }

    // ----- content (fades + slides on section change) -----
    let f = s.sfade.value.clamp(0.0, 1.0);
    g.alpha.set(f);
    let base = g.push_xf(1.0, 0.0, 0.0, 0.0, 10.0 * (1.0 - f));
    let x0 = SIDE + 32.0;
    let cw = W - x0 - 32.0;
    g.text(SECTIONS[section as usize], x0, 22.0, cw, 36.0, 26.0, BOLD, Align::Left, WHITE);
    // Rows scroll under the fixed title; anything scrolled above it is clipped and not clickable.
    let top = 70.0;
    g.clip(SIDE, top, W - SIDE, H - top);
    let mut y = 80.0 - s.scroll.value;
    let mut dropdown: Option<(Key, f32, f32, f32)> = None;
    let card_h = rows.len() as f32 * ROW;
    let mut hit = |r: [f32; 4], act: SAct| {
        if r[1] + r[3] > top {
            hit(r, act)
        }
    };
    g.fill_rrect(x0 - 4.0, y, cw + 8.0, card_h, 14.0, hex(0xFFFFFF, 0.05));
    let right = x0 + cw - 16.0;
    for (ri, row) in rows.iter().enumerate() {
        if ri > 0 {
            g.fill_rect(x0 + 14.0, y, cw - 28.0, 1.0, hex(0xFFFFFF, 0.06));
        }
        let label = |t: &str, sub: &str| {
            if sub.is_empty() {
                g.text(t, x0 + 14.0, y, cw * 0.55, ROW, 14.0, MEDIUM, Align::Left, WHITE);
            } else {
                g.text(t, x0 + 14.0, y + 8.0, cw * 0.6, 22.0, 14.0, MEDIUM, Align::Left, WHITE);
                g.text(sub, x0 + 14.0, y + 28.0, cw * 0.6, 18.0, 12.0, REGULAR, Align::Left, DIM);
            }
        };
        let cy = y + ROW / 2.0;
        match row {
            Row::Toggle(k, t, sub) => {
                label(t, sub);
                let act = SAct::Toggle(*k);
                let on = toggles.iter().find(|(kk, _)| kk == k).map(|t| t.1).unwrap_or(false);
                let kv = s.knobs.get(k).map_or(on as u8 as f32, |sp| sp.value);
                let (tw, th) = (44.0, 26.0);
                let tx = right - tw;
                let track = [0.18 + (0.04 - 0.18) * kv.clamp(0.0, 1.0), 0.18 + (0.52 - 0.18) * kv.clamp(0.0, 1.0), 0.20 + (1.0 - 0.20) * kv.clamp(0.0, 1.0), 1.0];
                g.fill_rrect(tx, cy - th / 2.0, tw, th, th / 2.0, track);
                let kx = tx + 13.0 + 18.0 * kv;
                let squash = if pressed(act) { 1.18 } else { 1.0 };
                g.fill_rrect(kx - 10.0 * squash, cy - 10.0, 20.0 * squash, 20.0, 10.0, WHITE);
                hit([tx - 6.0, y, tw + 12.0, ROW], act);
            }
            Row::Page(i) => {
                let k = Key::Page(*i);
                let on = toggles.iter().find(|(kk, _)| *kk == k).map(|t| t.1).unwrap_or(true);
                label(PAGE_NAMES.get(*i as usize).copied().unwrap_or("Page"), if on { "Shown in the notch" } else { "Hidden" });
                let act = SAct::Toggle(k);
                let kv = s.knobs.get(&k).map_or(on as u8 as f32, |sp| sp.value);
                let (tw, th) = (44.0, 26.0);
                let tx = right - tw;
                let track = [0.18 + (0.04 - 0.18) * kv.clamp(0.0, 1.0), 0.18 + (0.52 - 0.18) * kv.clamp(0.0, 1.0), 0.20 + (1.0 - 0.20) * kv.clamp(0.0, 1.0), 1.0];
                g.fill_rrect(tx, cy - th / 2.0, tw, th, th / 2.0, track);
                let kx = tx + 13.0 + 18.0 * kv;
                let squash = if pressed(act) { 1.18 } else { 1.0 };
                g.fill_rrect(kx - 10.0 * squash, cy - 10.0, 20.0 * squash, 20.0, 10.0, WHITE);
                hit([tx - 6.0, y, tw + 12.0, ROW], act);
                // move up / down
                for (d, cx, glyph) in [(-1i8, tx - 78.0, '\u{E70E}'), (1, tx - 40.0, '\u{E70D}')] {
                    let act = SAct::Step(k, d);
                    let h = hov(act);
                    let sz = if pressed(act) { 0.86 } else { 1.0 };
                    g.circle(cx, cy, 14.0 * sz, hex(0xFFFFFF, 0.07 + 0.08 * h));
                    g.icon(glyph, cx, cy, 10.0 * sz, WHITE);
                    hit([cx - 16.0, cy - 16.0, 32.0, 32.0], act);
                }
            }
            Row::Step(k, t, sub) => {
                label(t, sub);
                let cycler = matches!(k, Key::Method | Key::Asr | Key::Slot0 | Key::Slot1 | Key::Display | Key::AiProvider);
                let vw = if cycler { 200.0 } else { 110.0 };
                let (minus, plus) = (SAct::Step(*k, -1), SAct::Step(*k, 1));
                let bx = right - 28.0;
                for (act, cx, glyph) in [(plus, bx + 14.0, if cycler { '\u{E76C}' } else { '\u{E710}' }), (minus, bx - vw - 14.0, if cycler { '\u{E76B}' } else { '\u{E738}' })] {
                    let h = hov(act);
                    let sz = if pressed(act) { 0.86 } else { 1.0 };
                    g.circle(cx, cy, 14.0 * sz, hex(0xFFFFFF, 0.07 + 0.08 * h));
                    g.icon(glyph, cx, cy, 10.0 * sz, WHITE);
                    hit([cx - 16.0, cy - 16.0, 32.0, 32.0], act);
                }
                g.text(&value(a, *k), bx - vw, y, vw, ROW, 13.5, SEMIBOLD, Align::Center, WHITE);
            }
            Row::Location => {
                label("Location", if s.locating { "Finding you…" } else { "Latitude, longitude" });
                let bw = 92.0;
                let act = SAct::Button(Key::Locate);
                let h = hov(act);
                g.fill_rrect(right - bw, cy - 16.0, bw, 32.0, 16.0, mix_rgba(hex(0xFFFFFF, 0.1), BLUE, 0.6 + 0.4 * h));
                g.text("Detect", right - bw, cy - 16.0, bw, 32.0, 13.0, SEMIBOLD, Align::Center, WHITE);
                hit([right - bw, cy - 16.0, bw, 32.0], act);
                let fx = right - bw - 10.0 - 2.0 * 118.0 - 8.0;
                field(s, g, Key::Lat, &value(a, Key::Lat), "Latitude", fx, cy, 118.0, &mut hit, hov(SAct::Field(Key::Lat)));
                field(s, g, Key::Lng, &value(a, Key::Lng), "Longitude", fx + 126.0, cy, 118.0, &mut hit, hov(SAct::Field(Key::Lng)));
            }
            Row::Button(k, t, sub, btn) => {
                label(t, sub);
                let act = SAct::Button(*k);
                let bw = 92.0;
                let h = hov(act);
                g.fill_rrect(right - bw, cy - 16.0, bw, 32.0, 16.0, hex(0xFFFFFF, 0.1 + 0.08 * h));
                g.text(btn, right - bw, cy - 16.0, bw, 32.0, 13.0, SEMIBOLD, Align::Center, WHITE);
                hit([right - bw, cy - 16.0, bw, 32.0], act);
            }
            Row::Info(t) => g.text(t, x0 + 14.0, y, cw - 28.0, ROW, 13.0, REGULAR, Align::Left, DIM),
            Row::Text(k, t, sub) => {
                label(t, sub);
                let fw = 300.0;
                let ph = match k {
                    Key::AiKey | Key::OpenAiKey | Key::ClaudeKey => "Paste your key",
                    Key::AiModel => crate::ask::Provider::from_index(a.store.settings.ask_provider).default_model(),
                    Key::IcsUrl => "Paste the link",
                    _ => "Automatic",
                };
                field(s, g, *k, &value(a, *k), ph, right - fw, cy, fw, &mut hit, hov(SAct::Field(*k)));
            }
            Row::Search(k, t, sub) => {
                label(t, sub);
                let fw = 300.0;
                field(s, g, *k, &value(a, *k), "Type to search", right - fw, cy, fw, &mut hit, hov(SAct::Field(*k)));
                if s.edit.as_ref().is_some_and(|e| e.0 == *k) {
                    dropdown = Some((*k, right - fw, cy + 18.0, fw));
                }
            }
        }
        y += ROW;
    }
    g.unclip();
    // Suggestion dropdown, drawn over the rows below (its hits are pushed last, so they win).
    if let Some((k, dx, dy, dw)) = dropdown {
        let q: String = s.edit.as_ref().map(|e| e.1.text.iter().collect()).unwrap_or_default();
        let items = suggestions(a, k, &q);
        let ih = 36.0;
        let n = items.len().min(6);
        let dh = if n == 0 { 40.0 } else { n as f32 * ih + 8.0 };
        g.fill_rrect(dx - 2.0, dy + 4.0, dw + 4.0, dh + 4.0, 12.0, hex(0x000000, 0.35)); // soft shadow
        g.fill_rrect(dx, dy, dw, dh, 11.0, hex(0x2B2B2F, 1.0));
        g.stroke_rrect(dx, dy, dw, dh, 11.0, 1.0, hex(0xFFFFFF, 0.08));
        if n == 0 {
            let hint = if q.trim().is_empty() { "Start typing…" } else { "No matches" };
            g.text(hint, dx + 14.0, dy, dw - 28.0, 40.0, 13.0, REGULAR, Align::Left, FAINT);
        }
        for (i, (label, detail)) in items.iter().take(6).enumerate() {
            let iy = dy + 4.0 + i as f32 * ih;
            let act = SAct::Pick(k, i as u8);
            let h = hov(act);
            if h > 0.01 || i == 0 {
                g.fill_rrect(dx + 4.0, iy, dw - 8.0, ih - 2.0, 8.0, hex(0xFFFFFF, if i == 0 { 0.06 } else { 0.0 } + 0.08 * h));
            }
            g.text(label, dx + 14.0, iy, dw * 0.55, ih - 2.0, 13.0, SEMIBOLD, Align::Left, WHITE);
            g.text(detail, dx + dw * 0.5, iy, dw * 0.5 - 14.0, ih - 2.0, 12.0, MEDIUM, Align::Right, DIM);
            hit([dx + 4.0, iy, dw - 8.0, ih - 2.0], act);
        }
    }
    // Preview line for the prayer section's next time / local clock.
    if section == 6 && !a.store.prayer.located() && a.store.prayer.enabled {
        g.text("Set a location (or press Detect) to see today's times.", x0, y + 12.0, cw, 20.0, 12.5, MEDIUM, Align::Left, FAINT);
    }
    g.set_xf(base);
    g.alpha.set(1.0);
    let _ = g.end();
    toggles
}

/// Countdown events: (title, next date) from today, nearest first.
fn countdown_presets() -> Vec<(String, (i64, i64, i64))> {
    let t = crate::store::local_at(now_ms());
    let today = store::days_from_civil(t.year as i64, t.month as i64, t.day as i64);
    let next = |m: i64, d: i64| {
        let y = t.year as i64;
        if store::days_from_civil(y, m, d) >= today { (y, m, d) } else { (y + 1, m, d) }
    };
    let sat = today + ((6 - t.dow as i64 + 7) % 7).max(1);
    let (ny, nm, _) = store::add_months(t.year as i64, t.month as i64, 1, 1);
    let eom = store::civil_from_days(store::days_from_civil(ny, nm, 1) - 1);
    let mut v = vec![
        ("New Year".to_string(), next(1, 1)),
        ("Valentine's Day".into(), next(2, 14)),
        ("April Fools' Day".into(), next(4, 1)),
        ("Halloween".into(), next(10, 31)),
        ("Christmas".into(), next(12, 25)),
        ("New Year's Eve".into(), next(12, 31)),
        ("Next weekend".into(), store::civil_from_days(sat)),
        ("End of the month".into(), eom),
    ];
    v.sort_by_key(|(_, (y, m, d))| store::days_from_civil(*y, *m, *d));
    v
}

/// (label, detail) rows for a search field's dropdown.
fn suggestions(a: &App, k: Key, q: &str) -> Vec<(String, String)> {
    let ql = q.trim().to_lowercase();
    match k {
        Key::ClockSearch if ql.is_empty() => Vec::new(),
        Key::ClockSearch => sys::search_zones(q)
            .into_iter()
            .take(6)
            .map(|z| {
                let off = sys::zone_offset_min(&z.key, now_ms()).unwrap_or(0);
                (sys::zone_city(&z.display, q), sys::offset_label(off))
            })
            .collect(),
        Key::CdSearch => {
            let t = crate::store::local_at(now_ms());
            let today = store::days_from_civil(t.year as i64, t.month as i64, t.day as i64);
            let (matched, custom) = cd_matches(&ql);
            let mut out: Vec<(String, String)> = matched
                .into_iter()
                .map(|(p, (y, m, d))| {
                    let days = store::days_from_civil(y, m, d) - today;
                    (p, if days == 0 { "Today".into() } else { format!("in {days} days") })
                })
                .collect();
            if custom {
                out.push((format!("“{}”", q.trim()), "Keep date".into())); // typed title goes last so Enter takes the event
            }
            out
        }
        _ => {
            let _ = a;
            Vec::new()
        }
    }
}

/// Presets matching the query (room left for the typed title), and whether to offer that title.
fn cd_matches(ql: &str) -> (Vec<(String, (i64, i64, i64))>, bool) {
    let presets = countdown_presets();
    let custom = !ql.is_empty() && !presets.iter().any(|(p, _)| p.to_lowercase() == ql);
    let m = presets
        .into_iter()
        .filter(|(p, _)| ql.is_empty() || p.to_lowercase().contains(ql))
        .take(if custom { 5 } else { 6 })
        .collect();
    (m, custom)
}

fn apply_pick(a: &mut App, k: Key, q: &str, i: usize) {
    match k {
        Key::ClockSearch => {
            if let Some(z) = sys::search_zones(q).into_iter().nth(i) {
                a.store.widgets.clock_tz = z.key.clone();
                a.store.widgets.clock_city = sys::zone_city(&z.display, q).chars().take(24).collect();
            }
        }
        Key::CdSearch => {
            let ql = q.trim().to_lowercase();
            let (matched, custom) = cd_matches(&ql);
            if let Some((p, (y, m, d))) = matched.into_iter().nth(i) {
                a.store.widgets.countdown_title = p;
                a.store.widgets.countdown_date = store::fmt_date(y, m, d);
            } else if custom {
                a.store.widgets.countdown_title = q.trim().chars().take(28).collect();
            }
        }
        _ => {}
    }
}

fn mix_rgba(a: Rgba, b: Rgba, t: f32) -> Rgba {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t, a[3] + (b[3] - a[3]) * t]
}

#[allow(clippy::too_many_arguments)]
fn field(s: &SettingsWin, g: &Gfx, k: Key, val: &str, ph: &str, x: f32, cy: f32, w: f32, hit: &mut impl FnMut([f32; 4], SAct), h: f32) {
    let act = SAct::Field(k);
    let editing = s.edit.as_ref().filter(|(ek, _)| *ek == k);
    let (y, fh) = (cy - 16.0, 32.0);
    g.fill_rrect(x, y, w, fh, 9.0, hex(0xFFFFFF, if editing.is_some() { 0.12 } else { 0.07 + 0.04 * h }));
    if editing.is_some() {
        g.stroke_rrect(x, y, w, fh, 9.0, 1.4, BLUE);
    }
    match editing {
        Some((_, ed)) => {
            let text: String = ed.text.iter().collect();
            let before: String = ed.text[..ed.cursor].iter().collect();
            if ed.focused && !text.is_empty() {
                g.fill_rrect(x + 7.0, y + 7.0, g.measure(&text, 13.0, REGULAR).min(w - 14.0) + 6.0, fh - 14.0, 4.0, hex(0x0A84FF, 0.45));
            }
            g.text(&text, x + 10.0, y, w - 20.0, fh, 13.0, REGULAR, Align::Left, WHITE);
            if !ed.focused || text.is_empty() {
                let cx = x + 10.0 + g.measure(&before, 13.0, REGULAR);
                g.fill_rect(cx.min(x + w - 8.0), y + 8.0, 1.6, fh - 16.0, BLUE);
            }
        }
        None if val.is_empty() => g.text(ph, x + 10.0, y, w - 20.0, fh, 13.0, REGULAR, Align::Left, FAINT),
        None => g.text(val, x + 10.0, y, w - 20.0, fh, 13.0, REGULAR, Align::Left, WHITE),
    }
    hit([x, y, w, fh], act);
}


#[cfg(test)]
mod tests {
    #[test]
    fn countdown_search_prefers_events() {
        let (m, custom) = super::cd_matches("chr");
        assert_eq!(m[0].0, "Christmas"); // Enter (index 0) takes the event, not the typed prefix
        assert!(custom);
        let (m, custom) = super::cd_matches("christmas");
        assert_eq!(m.len(), 1);
        assert!(!custom);
        let (m, custom) = super::cd_matches("");
        assert_eq!((m.len(), custom), (6, false));
        let (_, custom) = super::cd_matches("dentist");
        assert!(custom);
    }
}
