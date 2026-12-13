//! Application state + event handling. Everything runs on the UI thread; OS
//! sources reach us as posted messages (see sys.rs). Rendering happens only
//! while a spring is moving or something changed.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::time::Instant;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Power::POWERBROADCAST_SETTING;
use windows::Win32::System::SystemServices::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForMonitor;
use windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::anim::{self, Spring};
use crate::gfx::{hex, Gfx, Image, Rgba};
use crate::lyrics::{self, Lyrics};
use crate::media::{self, Snap};
use crate::store::{self, local_at, now_ms, Focus, FocusEvent, Store, Todo};
use crate::sys::{self, *};

mod live;
mod modules;
use live::peek_page;
pub use live::Live;
pub use modules::{is_link, LAUNCHER_SLOTS};

/// Window size in DIPs. The window never resizes; the notch animates inside it
/// and the window region limits hit-testing to the visible shape.
pub const MAX_W: f32 = 900.0;
pub const MAX_H: f32 = 340.0;
pub const CX: f32 = MAX_W / 2.0;
pub const FLARE: f32 = 9.0;
/// Floating style: gap between the screen's top edge and the island.
pub const FLOAT_GAP: f32 = 10.0;
pub const BAR_H: f32 = 30.0;
/// Width of every open page: tabs stay put under the cursor, pages morph in height only.
pub const PAGE_W: f32 = 680.0;

const T_HOVER: usize = 1;
const T_LEAVE: usize = 2;
const T_PEEK: usize = 3;
const T_TICK: usize = 4;
const T_SCHED: usize = 5;
pub const T_LANG: usize = 6;
const T_CLOCK: usize = 7;
const T_LYRIC: usize = 9;
const T_REST: usize = 10;
const T_BLINK: usize = 11;
const T_WAVE: usize = 12;
const T_PREVIEW: usize = 13;
const T_PEEKS: usize = 14;
const T_MOOD: usize = 15;
const T_LYRIC_DEMO: usize = 16;
const T_CAL: usize = 18;
const T_LS: usize = 19;
/// While an app is in front on this monitor: a cheap full-screen check every second (replaces
/// a location-change hook that woke Piko for every move of a video player's windows).
const T_FS: usize = 21;
/// Notes: save a moment after the last keystroke.
const T_NOTE_SAVE: usize = 22;
/// A destructive button's "click again to confirm" lapses.
const T_CONFIRM: usize = 23;
/// Developer page: refresh the listening servers while it's open.
const T_SERVERS: usize = 24;
/// Equaliser: read the output level while the bars are on screen.
const T_METER: usize = 25;
/// Looks for updates (at most once a day).
const T_UPDATE: usize = 26;
/// A panel summoned from the menu bar (notch off) has closed: hide the notch again.
const T_UNSUMMON: usize = 27;
/// A look at what covers each display, for the dock and the menu bar: full screen in place (F11, a
/// video) and windows on displays without the focus announce nothing.
pub const T_COVER: usize = 28;
pub const COVER_MS: u32 = 1000;
const METER_MS: u32 = 40;
/// Collapse: how long content gets to leave before the shell follows (reference: ~90–120 ms).
const SHELL_DELAY: std::time::Duration = std::time::Duration::from_millis(15);
/// Media key reserved for the lyrics preview (never produced by a real session).
const DEMO_KEY: u64 = 0x15_1e7_de30;

/// Every place the open notch can show. The first 21 are modules (tab bar / More grid);
/// the rest are transient surfaces opened by an event.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Page {
    Media,
    Calendar,
    Shelf,
    Focus,
    Clipboard,
    /// Tasks.
    Todo,
    Launcher,
    /// Control center: radios, sliders, sound mixer, hidden tray icons.
    Panel,
    Notifications,
    /// Universal Share: nearby devices, transfers, iPhone.
    Share,
    Monitor,
    Downloads,
    Screenshots,
    Meetings,
    Notes,
    Developer,
    Workspaces,
    /// AI actions and the Ask bar (Ctrl+Alt+Space).
    Ask,
    Gaming,
    Packages,
    Widgets,
    /// Every module in a grid (the tab bar holds only favourites).
    More,
    /// A phone wants to send something: Accept / Decline.
    Incoming,
    /// QR to pair Piko Companion (Android).
    Pair,
    /// Quick Share: pick the Android phone to send to.
    SendTo,
}

/// Modules in the More grid's order. Settings is its own window, reached from the
/// gear and the last tile.
pub const MODULES: [Page; 21] = [
    Page::Media,
    Page::Calendar,
    Page::Shelf,
    Page::Focus,
    Page::Clipboard,
    Page::Todo,
    Page::Launcher,
    Page::Panel,
    Page::Notifications,
    Page::Share,
    Page::Monitor,
    Page::Downloads,
    Page::Screenshots,
    Page::Meetings,
    Page::Notes,
    Page::Developer,
    Page::Workspaces,
    Page::Ask,
    Page::Gaming,
    Page::Packages,
    Page::Widgets,
];

impl Page {
    /// Stable id for settings (tab bar order, last page).
    pub fn id(self) -> &'static str {
        match self {
            Page::Media => "media",
            Page::Calendar => "calendar",
            Page::Shelf => "shelf",
            Page::Focus => "focus",
            Page::Clipboard => "clipboard",
            Page::Todo => "tasks",
            Page::Launcher => "launcher",
            Page::Panel => "control",
            Page::Notifications => "notifications",
            Page::Share => "share",
            Page::Monitor => "monitor",
            Page::Downloads => "downloads",
            Page::Screenshots => "screenshots",
            Page::Meetings => "meetings",
            Page::Notes => "notes",
            Page::Developer => "developer",
            Page::Workspaces => "workspaces",
            Page::Ask => "ai",
            Page::Gaming => "gaming",
            Page::Packages => "packages",
            Page::Widgets => "widgets",
            Page::More => "more",
            Page::Incoming => "incoming",
            Page::Pair => "pair",
            Page::SendTo => "sendto",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Page::Media => "Media",
            Page::Calendar => "Calendar",
            Page::Shelf => "Shelf",
            Page::Focus => "Focus",
            Page::Clipboard => "Clipboard",
            Page::Todo => "Tasks",
            Page::Launcher => "Launcher",
            Page::Panel => "Control",
            Page::Notifications => "Notifications",
            Page::Share => "Share",
            Page::Monitor => "Monitor",
            Page::Downloads => "Downloads",
            Page::Screenshots => "Screenshots",
            Page::Meetings => "Meetings",
            Page::Notes => "Notes",
            Page::Developer => "Developer",
            Page::Workspaces => "Workspaces",
            Page::Ask => "AI",
            Page::Gaming => "Gaming",
            Page::Packages => "Packages",
            Page::Widgets => "Widgets",
            Page::More => "All modules",
            Page::Incoming => "Incoming",
            Page::Pair => "Pair",
            Page::SendTo => "Send",
        }
    }

    pub fn from_id(id: &str) -> Option<Page> {
        MODULES.into_iter().find(|p| p.id() == id)
    }

    /// Opened by an event, not by navigation (no tab, never remembered as the last page).
    pub fn transient(self) -> bool {
        matches!(self, Page::Incoming | Page::Pair | Page::SendTo)
    }
}

/// A Quick Share request waiting for Accept / Decline, with the code the phone shows.
pub struct QsAsk {
    pub id: u64,
    pub from: String,
    pub pin: String,
    pub files: Vec<(String, u64)>,
    pub texts: Vec<String>,
}

/// WM_COPYDATA tag: a second `piko.exe --send <files>` (Explorer's Send to) hands over its files.
pub const COPYDATA_SEND: usize = 0x51534E44; // "QSND"

/// LocalSend's (single) outgoing transfer in `xfers`; Quick Share ids count up from 1.
pub const LS_XFER: u64 = u64::MAX;

/// A transfer running in the background (a live activity; open the notch on it for details).
pub struct Xfer {
    pub id: u64,
    pub peer: String,
    pub out: bool,
    pub done: u64,
    pub total: u64,
    pub start: Instant,
}

/// A finished transfer, for the Share page's history (this session only).
pub struct XferLog {
    pub peer: String,
    pub out: bool,
    pub ok: bool,
    pub detail: String,
    pub at: i64,
}

/// What a right-click landed on, with what its menu can offer.
pub struct Target {
    pub shelf: Option<usize>,
    pub clip: Option<usize>,
    pub image: bool,
    pub sharing: bool,
    pub phones: Vec<String>,
    pub androids: Vec<String>,
    pub quick_share: bool,
    pub iphone: bool,
}

/// Ask bar state.
#[derive(Default)]
pub struct AskState {
    pub translate: bool,
    pub query: String,
    pub answer: String,
    pub busy: bool,
    pub err: bool,
    /// A calculator answer (shown big).
    pub math: bool,
    pub gen: u64,
    /// Characters revealed so far: streamed text types itself out smoothly.
    pub shown: f32,
    pub scroll: f32,
    pub copied_at: i64,
    /// Settings: result of checking a pasted key.
    pub key_check: String,
    /// The AI this question goes to (index into `ask::PROVIDERS`).
    pub provider: u8,
    /// The action chip that asked (0 none, 1 summarize, 2 rewrite, 3 explain, 4 translate).
    pub action: u8,
}

/// Which text input owns the keyboard. Inputs keep their drafts when focus moves between them.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Field {
    #[default]
    None,
    Todo,
    Ask,
    Wifi,
    ClipSearch,
    AppSearch,
    Note,
    PkgSearch,
}

/// How a status peek reads.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    Info,
    Good,
    Bad,
}

#[derive(Clone, PartialEq, Debug)]
pub enum PeekKind {
    Volume,
    Brightness,
    Caps(bool),
    Lang(String, String),
    Power { charging: bool, pct: u8 },
    LowBattery(u8),
    Net { online: bool, name: String, wifi: bool },
    Output(String),
    Reminder(String),
    Focus(String),
    Track,
    Note(u32),
    Privacy { cam: bool, app: String },
    /// Something arrived from a paired phone: (what, detail).
    Phone(String, String),
    /// Quick Share send: accept on the phone, whose code must match (what, "Code 1234").
    /// Important, so a mirrored phone notification can't cover the code.
    Code(String, String),
    /// Calendar event coming up: (title, when).
    Event(String, String),
    /// Shelf file converted: (new file name, worked).
    Converted(String, bool),
    /// Smart OCR result: (first words, found any text).
    Copied(String, bool),
    /// A new screenshot (its path, for the preview).
    Shot(String),
    /// A finished operation (download, install, workspace…): icon, tone, title, detail.
    Status(char, Tone, String, String),
}

pub struct Peek {
    pub kind: PeekKind,
    pub until: i64,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Act {
    Tab(Page),
    Toggle,
    Next,
    Prev,
    Seek,
    Lyrics,
    Line(i64),
    /// Media: switch to another app's session (index into the session list).
    Session(u8),
    ShelfItem(usize),
    ShelfRemove(usize),
    ShelfClear,
    /// Clipboard: copy view row #n, pin/unpin it, filter, search box, clear history.
    Clip(usize),
    ClipPin(usize),
    ClipFilter(u8),
    ClipClear,
    /// Clipboard: the search box.
    ClipSearchFocus,
    FocusToggle,
    FocusSkip,
    FocusReset,
    /// Focus page mode: 0 Pomodoro, 1 Timer, 2 Stopwatch.
    FocusMode(u8),
    TimerToggle,
    TimerReset,
    TimerPreset(u16),
    /// ±1 minute on the timer.
    TimerAdj(i8),
    SwToggle,
    SwLap,
    SwReset,
    TodoInput,
    TodoCheck(usize),
    TodoDelete(usize),
    NotesClear,
    AskInput,
    AskCopy,
    /// Switch to the next AI that has a key.
    AskProvider,
    /// AI action on the latest copied text: 1 summarize, 2 rewrite, 3 explain, 4 translate.
    AiAction(u8),
    /// Header button: open the Ask bar.
    OpenAsk,
    /// Answer to a phone's send request: 0 decline, 1 accept, 2 always accept.
    LsDecide(u8),
    /// Answer to an Android phone's pair request.
    KdePair(bool),
    /// Answer to a Quick Share request.
    QsDecide(bool),
    /// Quick Share picker: send to phone #n.
    QsSend(u8),
    /// Stop transfer #n.
    XferCancel(u8),
    /// Shelf page while dragging files: the "Send to phone" drop zone (not clickable).
    DropSend,
    /// Close a pinned page (the pairing QR).
    Close,
    /// Header button: the control center on/off.
    Panel,
    /// Calendar: -1/+1 month, 0 back to today.
    CalMonth(i8),
    /// Calendar: pick a day of the shown month.
    CalDay(u8),
    /// Dismiss one app's notifications (by a note id of that app).
    NoteDismiss(u32),
    /// Quick panel switch: 0 Wi-Fi, 1 Bluetooth, 2 mic, 3 keep awake, 4 dark mode, 5 snip.
    Quick(u8),
    /// Quick panel slider being dragged: 0 brightness, 1 volume.
    QSlider(u8),
    /// A hidden tray icon in the quick panel (left click).
    Tray(u8),
    /// Quick panel view: 0 controls, 1 Wi-Fi, 2 Bluetooth, 3 hidden icons, 4 sound mixer.
    PanelView(u8),
    /// Wi-Fi network #n (join), rescan, Windows' Wi-Fi page.
    WifiNet(u8),
    WifiScan,
    /// Bluetooth device #n, scan for new ones, Windows' Bluetooth page.
    BtDev(usize),
    BtScan,
    ConnSettings,
    /// Sound mixer: app #n's volume slider (dragged) and its mute button.
    MixVol(usize),
    MixMute(usize),
    /// Open the meeting link of upcoming event #n.
    Join(usize),
    /// Open the app behind notification `id`.
    Note(u32),
    OpenSettings,
    /// Open Settings on a section.
    SettingsAt(u8),
    /// Shelf: show/hide the pairing QR (starts sharing if it was off).
    Phone,
    PhoneStop,
    /// Share page tab: 0 Nearby, 1 Transfers, 2 iPhone.
    ShareTab(u8),
    /// Share: choose files to send (Open dialog → Quick Share picker).
    ShareSend,
    /// Share: Quick Share visibility on/off.
    QsVisible,
    SmbCopy,
    ShortcutsCopy,
    /// Launcher: start result/pinned app #n, pin/unpin it.
    App(usize),
    AppPin(usize),
    LauncherSearch,
    /// Downloads row #n (recent list): open, show in folder, keep on shelf.
    DlOpen(usize),
    DlReveal(usize),
    DlShelf(usize),
    /// Screenshot #n: open, copy, keep on shelf, move to Recycle Bin.
    ShotOpen(usize),
    ShotCopy(usize),
    ShotShelf(usize),
    ShotDelete(usize),
    Snip,
    /// Open a known folder: 0 Downloads, 1 Screenshots.
    OpenFolder(u8),
    /// Notes: pick #n, new, delete current, copy current, edit.
    NoteSel(usize),
    NoteNew,
    NoteDelete,
    NoteCopy,
    NoteEdit,
    /// Developer: open / stop local server #n.
    ServerOpen(usize),
    ServerStop(usize),
    /// Workspaces: save the open apps, launch / delete #n.
    WsSave,
    WsLaunch(usize),
    WsDelete(usize),
    /// Gaming: game mode on/off, automatic for full-screen apps.
    GameToggle,
    GameAuto,
    /// Packages: tab (0 updates, 1 search), check for updates, search box, install/upgrade row #n.
    PkgTab(u8),
    PkgRefresh,
    PkgSearch,
    PkgInstall(usize),
}

impl Act {
    /// Actions that destroy or interrupt something: the first click arms, the second confirms.
    pub fn destructive(self) -> bool {
        matches!(self, Act::ShelfClear | Act::ClipClear | Act::NoteDelete | Act::ServerStop(_) | Act::WsDelete(_) | Act::PkgInstall(_) | Act::ShotDelete(_) | Act::NotesClear)
    }
}

#[derive(Default)]
pub struct Editor {
    pub text: Vec<char>,
    pub cursor: usize,
    pub focused: bool,
    /// Other end of the selection (Shift+arrows, Ctrl+A); None = no selection.
    pub anchor: Option<usize>,
    pub(crate) undo: Vec<(Vec<char>, usize)>,
    pub(crate) redo: Vec<(Vec<char>, usize)>,
    /// Longest text allowed (0 = `MAX`). Notes allow far more than a one-line field.
    pub limit: usize,
}

impl Editor {
    pub const MAX: usize = 300;

    pub fn cap(&self) -> usize {
        if self.limit == 0 { Self::MAX } else { self.limit }
    }

    /// A line break (multi-line fields only; `insert` drops control characters).
    pub fn newline(&mut self) {
        if self.text.len() >= self.cap() {
            return;
        }
        self.snapshot();
        self.take_selection();
        self.text.insert(self.cursor, '\n');
        self.cursor += 1;
    }

    pub fn string(&self) -> String {
        self.text.iter().collect()
    }

    /// Selected range (start, end), if any.
    pub fn selection(&self) -> Option<(usize, usize)> {
        let a = self.anchor?;
        (a != self.cursor).then(|| (a.min(self.cursor), a.max(self.cursor)))
    }

    pub fn selected(&self) -> Option<String> {
        self.selection().map(|(s, e)| self.text[s..e].iter().collect())
    }

    /// Remember the text before a change (one undo step per change).
    fn snapshot(&mut self) {
        if self.undo.last().is_some_and(|u| u.0 == self.text) {
            return;
        }
        self.undo.push((self.text.clone(), self.cursor));
        if self.undo.len() > 100 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn take_selection(&mut self) -> bool {
        match self.selection() {
            Some((s, e)) => {
                self.text.drain(s..e);
                self.cursor = s;
                self.anchor = None;
                true
            }
            None => {
                self.anchor = None;
                false
            }
        }
    }

    /// Type or paste: replaces the selection.
    pub fn insert(&mut self, s: &str) {
        self.snapshot();
        self.take_selection();
        let room = self.cap().saturating_sub(self.text.len());
        let chars: Vec<char> = s.chars().filter(|c| !c.is_control()).take(room).collect();
        let n = chars.len();
        self.text.splice(self.cursor..self.cursor, chars);
        self.cursor += n;
    }

    /// Backspace (whole word with Ctrl), or delete the selection.
    pub fn backspace(&mut self, word: bool) {
        self.snapshot();
        if self.take_selection() || self.cursor == 0 {
            return;
        }
        let mut from = self.cursor - 1;
        if word {
            while from > 0 && self.text[from].is_whitespace() {
                from -= 1;
            }
            while from > 0 && !self.text[from - 1].is_whitespace() {
                from -= 1;
            }
        }
        self.text.drain(from..self.cursor);
        self.cursor = from;
    }

    pub fn delete(&mut self) {
        self.snapshot();
        if !self.take_selection() && self.cursor < self.text.len() {
            self.text.remove(self.cursor);
        }
    }

    /// Move the cursor; with `extend` (Shift) the selection grows instead.
    pub fn move_to(&mut self, to: usize, extend: bool) {
        if extend {
            self.anchor.get_or_insert(self.cursor);
        } else {
            self.anchor = None;
        }
        self.cursor = to.min(self.text.len());
    }

    pub fn select_all(&mut self) {
        self.anchor = Some(0);
        self.cursor = self.text.len();
    }

    pub fn undo(&mut self) {
        if let Some((t, c)) = self.undo.pop() {
            self.redo.push((std::mem::replace(&mut self.text, t), self.cursor));
            self.cursor = c.min(self.text.len());
            self.anchor = None;
        }
    }

    pub fn redo(&mut self) {
        if let Some((t, c)) = self.redo.pop() {
            self.undo.push((std::mem::replace(&mut self.text, t), self.cursor));
            self.cursor = c.min(self.text.len());
            self.anchor = None;
        }
    }
}

pub struct Fx {
    pub hover: Spring,
    pub press: Spring,
}

pub struct Roll {
    pub from: String,
    pub to: String,
    pub start: Instant,
}

pub const ROLL_SECS: f32 = 0.42;

pub struct App {
    pub hwnd: HWND,
    pub gfx: Gfx,
    pub scale: f32,
    pub mon: HMONITOR,
    // motion
    pub w: Spring,
    pub h: Spring,
    pub r: Spring,
    pub reveal: Spring,
    pub cfade: Spring,
    pub pfade: Spring,
    pub level: Spring,
    pub wobble: Spring,
    pub lscroll: Spring,
    /// Sliding highlight under the active tab (matchedGeometryEffect).
    pub tab_x: Spring,
    /// Icon "pop" when the compact activity changes (symbolEffect bounce).
    pub pop: Spring,
    /// 0 = paused glyph, 1 = playing glyph (symbol replace morph).
    pub play_morph: Spring,
    /// Per-control hover/press springs.
    pub fx: HashMap<Act, Fx>,
    /// Rolling-digit transitions (contentTransition(.numericText)).
    pub rolls: std::cell::RefCell<HashMap<&'static str, Roll>>,
    pub prev_page: Option<Page>,
    pub born: Instant,
    last_frame: Instant,
    /// Smoothed vsync period, and whether the previous frame was mid-animation.
    frame_dt: f32,
    was_moving: bool,
    pub dirty: bool,
    pub anim_ok: bool,
    compact_id: u32,
    region: (i32, i32, i32, i32),
    tick_ms: u32,
    // interaction
    pub expanded: bool,
    inside: bool,
    tracking: bool,
    pub dragging_files: bool,
    /// A file drag is over the "Send to phone" zone.
    pub drop_send: bool,
    pub page: Page,
    pub hits: Vec<([f32; 4], Act)>,
    pub hot: Option<Act>,
    pub mouse: (f32, f32),
    press: Option<(Act, f32, f32)>,
    pub scrub: Option<f32>,
    /// The focused text input's editor, which input it is, and the other inputs' drafts.
    pub edit: Editor,
    pub field: Field,
    pub drafts: HashMap<Field, Editor>,
    pub todo_scroll: usize,
    pub hidden: bool,
    /// The notch is turned off but one of its panels was opened from the menu bar: shown until
    /// that panel closes.
    summoned: bool,
    /// Vertical scroll of each page's list (kept while you move between pages), and the
    /// furthest each can scroll (written while drawing).
    pub scrolls: HashMap<Page, Spring>,
    pub scroll_max: std::cell::RefCell<HashMap<Page, f32>>,
    /// Horizontal scroll of the shelf and the screenshot strip.
    pub shelf_x: Spring,
    pub shots_x: Spring,
    /// A destructive button armed by its first click (the second confirms).
    pub confirm: Option<Act>,
    // data
    pub peek: Option<Peek>,
    pub media: Option<Snap>,
    pub art: Option<Image>,
    pub accent: Rgba,
    pub lyrics: Option<Lyrics>,
    pub lyrics_on: bool,
    lyrics_key: u64,
    pub audio: Option<sys::Audio>,
    /// Equaliser bar levels (0..1), their noise seed, and whether the level meter runs.
    eq: [f32; 5],
    eq_seed: u32,
    meter_on: bool,
    pub volume: f32,
    pub muted: bool,
    pub brightness: f32,
    /// Power notifications within 1.5 s of registering are the initial values
    /// (sent for some settings, not for others), not changes.
    power_since: Instant,
    pub battery: (bool, u8, bool),
    pub net: Option<Net>,
    caps: bool,
    pub hkl: isize,
    pub store: Store,
    pub focus: Focus,
    pub thumbs: HashMap<u64, Image>,
    pub clips: Vec<String>,
    ignore_clip: bool,
    /// Phone sharing: the pairing URL while serving, its QR modules, and the shelf's QR card.
    pub share_url: Option<String>,
    pub share_qr: Option<(usize, Vec<bool>)>,
    pub show_qr: bool,
    /// Pinned clipboard items (in memory, like the history) and the filter (0 all, 1 pinned, 2 links).
    pub clip_pins: Vec<String>,
    pub clip_filter: u8,
    pub ask: AskState,
    /// Nearby sharing: running?, phones found, and the request waiting for an answer
    /// (id, from, fingerprint, files, text).
    pub ls_on: bool,
    pub ls_devices: Vec<crate::localsend::Device>,
    pub ls_incoming: Option<(u64, String, String, Vec<(String, u64)>, Option<String>)>,
    /// Android link: running?, phones connected now, and a pair request waiting (id, name).
    pub kde_on: bool,
    pub kde_phones: Vec<crate::kdeconnect::Phone>,
    pub kde_pair: Option<(String, String)>,
    /// Quick Share (Android phones, no app): running?, phones seen while the picker is open,
    /// the request waiting for an answer, what the picker will send, transfers running.
    pub qs_on: bool,
    /// The (visible, public ok) last applied, so other settings changes don't re-advertise.
    qs_vis: (bool, bool),
    pub qs_devices: Vec<crate::quickshare::Device>,
    pub qs_incoming: Option<QsAsk>,
    pub qs_pick: Option<crate::quickshare::What>,
    pub xfers: Vec<Xfer>,
    pub xfer_log: Vec<XferLog>,
    /// Share page tab: 0 Nearby, 1 Transfers, 2 iPhone.
    pub share_tab: u8,
    /// The Piko Companion pairing QR (modules) while its page is open.
    pub pair_qr: Option<(usize, Vec<bool>)>,
    /// Quick panel state (read when it opens).
    pub radios: crate::quick::Radios,
    /// Calendar on the Today page: months from now, and the picked day (y, m, d).
    pub cal_offset: i64,
    pub cal_sel: Option<(i64, i64, i64)>,
    /// Notifications dismissed this session.
    pub dismissed: std::collections::HashSet<u32>,
    pub mic_muted: Option<bool>,
    /// Windows' apps are dark (the app itself follows `theme_dark`).
    pub dark: bool,
    /// Hidden tray icons for the quick panel: (name, program, icon).
    pub tray: Vec<(String, String, Option<Image>)>,
    /// Quick panel sub-view and its lists.
    pub panel_view: u8,
    pub wifi: Option<Result<Vec<crate::conn::Net>, String>>,
    pub bt: Vec<crate::conn::Bt>,
    pub wifi_busy: bool,
    pub bt_busy: bool,
    /// The network waiting for a password (typed in the panel), and a short status line.
    pub wifi_pw: Option<String>,
    pub wifi_note: Option<String>,
    pub bt_note: Option<String>,
    pub panel_scroll: f32,
    /// Sound mixer: apps playing audio, and the one whose slider is being dragged.
    pub mixer: Vec<sys::MixerApp>,
    pub awake: bool,
    /// Power saver (Windows' best power efficiency mode), as last read or set.
    pub power_saver: bool,
    /// Focus page mode (0 Pomodoro, 1 Timer, 2 Stopwatch), the timer and the stopwatch.
    pub focus_mode: u8,
    pub timer: store::Countdown,
    pub stopwatch: store::Stopwatch,
    /// Launcher: every app (scanned when first needed) and when.
    pub apps: Vec<crate::launcher::AppEntry>,
    apps_at: Option<Instant>,
    /// Monitor: recent samples (newest last) and when CPU went hot (for the opt-in alert).
    pub sys_hist: std::collections::VecDeque<crate::sysmon::Sample>,
    cpu_hot_since: Option<Instant>,
    cpu_alerted: bool,
    /// Developer: listening local servers.
    pub servers: Vec<crate::sysmon::Server>,
    /// Downloads folder: what's downloading and recently finished; paths already announced.
    pub dl: crate::downloads::Snapshot,
    dl_seen: std::collections::HashSet<String>,
    dl_ready: bool,
    /// Recent screenshots, newest first.
    pub shots: Vec<String>,
    /// Notes: the open note.
    pub note_sel: usize,
    /// Programs running for Packages (WinGet).
    pub runs: Vec<Run>,
    run_seq: u64,
    pub pkgs: Pkgs,
    /// Game mode: on, and whether it was switched on automatically (full screen).
    pub game: bool,
    game_auto_on: bool,
    /// Battery saver is on (decorative motion pauses).
    pub saver: bool,
    /// Windows accessibility: high contrast (solid border, no glass) and transparency effects.
    pub high_contrast: bool,
    pub transparency: bool,
    /// Closing: the shell waits until this instant for the content to leave first.
    hold_shell: Option<Instant>,
    /// Minimal presentation: up to two activities split off the notch as bubbles. How far each
    /// has split (0 inside the notch, 1 detached) and what it shows (kept while it merges back).
    pub split: [Spring; 2],
    pub bubble_live: [Option<Live>; 2],
    /// Open on this page (a bubble was clicked) instead of the primary activity's.
    expand_to: Option<Page>,
    /// System monitor sampling interval asked of the sampler thread (0 = stopped).
    sampler_ms: u32,
    /// App icons already requested (so a re-render doesn't ask again).
    pub icon_req: std::collections::HashSet<u64>,
    /// Last sound-mixer write (drags are throttled).
    mix_at: Instant,
    /// Where the cursor was at the companion's last glance (screen pixels).
    glance_pt: (i32, i32),
    swipe_acc: i32,
    swipe_at: Instant,
    /// Calendar events for the coming week, the load status, and reminders already shown.
    pub events: Vec<crate::calendar::Event>,
    pub cal_status: String,
    cal_fired: Vec<(i64, String)>,
    cal_url_seen: String,
    /// What the lyrics preview replaced: (media, lyrics, lyrics key).
    demo_saved: Option<(Option<Snap>, Option<Lyrics>, u64)>,
    pub copied: Option<(usize, i64)>,
    pub notes: Vec<crate::notify::Note>,
    pub note_icons: HashMap<u32, Image>,
    pub privacy: sys::Privacy,
    /// Resting companion: 0 awake (clock), 1 eyes, 2 dozing.
    pub rest: u8,
    rest_armed: bool,
    pub waving: bool,
    /// Settings "Preview companion": step through eyes → blink → doze → wave.
    preview_step: u8,
    /// Companion expression: 0 neutral, 1 look left, 2 look right, 3 happy,
    /// 4 surprised, 5 wink, 6 heart eyes, 7 squint.
    /// The companion's face: one spring per feature (see `face.rs`), the current
    /// expression, a reaction waiting for a peek to end, and recent Caps taps.
    pub face: [Spring; crate::face::N],
    pub expr: crate::face::Expr,
    pending_expr: Option<(crate::face::Expr, u32)>,
    caps_taps: Vec<Instant>,
    pub zfloat: Spring,
    /// Settings "Preview every peek": remaining demo peeks, shown one after another.
    peek_demo: Vec<PeekKind>,
    pub blink: Spring,
    /// Opened with the hotkey: stays open until hotkey/Esc/click elsewhere.
    pinned: bool,
    /// Peeks waiting their turn (important ones that arrived while the island was open,
    /// hidden, or showing another important one). Bounded, deduplicated, ordered by priority.
    queue: std::collections::VecDeque<(PeekKind, u32)>,
    pub settings_win: Option<crate::settings::SettingsWin>,
    /// The dock window (`crate::dock`), while it's turned on.
    pub dock: Option<crate::dock::Docks>,
    /// The menu bar's windows, while it is on (`crate::menubar`).
    pub menubar: Option<crate::menubar::Bars>,
}

/// A program started from the notch (WinGet).
pub struct Run {
    pub id: u64,
    pub tag: crate::runner::Tag,
    pub label: String,
    pub pid: u32,
    pub started: Instant,
}

/// Packages (WinGet) page state.
#[derive(Default)]
pub struct Pkgs {
    pub tab: u8,
    /// None = not checked yet, Some(false) = WinGet missing.
    pub available: Option<bool>,
    pub updates: Option<Vec<crate::runner::Pkg>>,
    pub results: Vec<crate::runner::Pkg>,
    pub error: Option<String>,
    pub checked_at: i64,
}

/// Clipboard history length (pinned items don't count and are never dropped).
pub const CLIP_MAX: usize = 50;

pub fn path_key(p: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    p.hash(&mut h);
    h.finish()
}

fn primary_monitor() -> HMONITOR {
    unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) }
}

impl App {
    /// The app's surfaces are dark: Settings ▸ Appearance, or Windows' own mode.
    pub fn theme_dark(&self) -> bool {
        match self.store.settings.appearance {
            1 => false,
            2 => true,
            _ => self.dark,
        }
    }

    pub fn new(hwnd: HWND) -> windows::core::Result<Self> {
        let mon = primary_monitor();
        let scale = monitor_scale(mon);
        let gfx = Gfx::new(hwnd, (MAX_W * scale).ceil() as u32, (MAX_H * scale).ceil() as u32)?;
        let store = Store::load();
        anim::set_profile(if sys::animations_enabled() { store.settings.motion } else { 3 });
        let page = Page::from_id(&store.last_page).unwrap_or(Page::Media);
        let mut a = Self {
            hwnd,
            gfx,
            scale,
            mon,
            // Settle at a fifth of a DIP: below a pixel, so no invisible tail frames.
            w: Spring::new(0.0, 0.2),
            h: Spring::new(0.0, 0.2),
            r: Spring::new(BAR_H / 2.0, 0.2),
            reveal: Spring::new(0.0, 0.002),
            cfade: Spring::new(1.0, 0.002),
            pfade: Spring::new(1.0, 0.002),
            level: Spring::new(0.0, 0.001),
            wobble: Spring::new(0.0, 0.05),
            lscroll: Spring::new(0.0, 0.1),
            tab_x: Spring::new(0.0, 0.05),
            pop: Spring::new(1.0, 0.002),
            play_morph: Spring::new(0.0, 0.002),
            fx: HashMap::new(),
            rolls: std::cell::RefCell::new(HashMap::new()),
            prev_page: None,
            born: Instant::now(),
            last_frame: Instant::now(),
            frame_dt: 1.0 / 60.0,
            was_moving: false,
            dirty: true,
            anim_ok: sys::animations_enabled() && store.settings.motion != 3,
            compact_id: 0,
            region: (0, 0, 0, 0),
            tick_ms: 0,
            expanded: false,
            inside: false,
            tracking: false,
            dragging_files: false,
            drop_send: false,
            page,
            hits: Vec::new(),
            hot: None,
            mouse: (-1.0, -1.0),
            press: None,
            scrub: None,
            edit: Editor::default(),
            field: Field::None,
            drafts: HashMap::new(),
            todo_scroll: 0,
            hidden: false,
            summoned: false,
            scrolls: HashMap::new(),
            scroll_max: Default::default(),
            shelf_x: Spring::new(0.0, 0.1),
            shots_x: Spring::new(0.0, 0.1),
            confirm: None,
            peek: None,
            media: None,
            art: None,
            accent: hex(0xFFFFFF, 1.0),
            lyrics: None,
            lyrics_on: false,
            lyrics_key: 0,
            audio: None,
            eq: [0.0; 5],
            eq_seed: 0x9E37_79B9,
            meter_on: false,
            volume: 0.0,
            muted: false,
            brightness: 0.0,
            power_since: Instant::now(),
            battery: sys::battery(),
            net: None,
            caps: false,
            hkl: 0,
            store,
            focus: Focus::default(),
            thumbs: HashMap::new(),
            clips: Vec::new(),
            share_url: None,
            share_qr: None,
            show_qr: false,
            demo_saved: None,
            clip_pins: Vec::new(),
            clip_filter: 0,
            ask: AskState::default(),
            ls_on: false,
            ls_devices: Vec::new(),
            ls_incoming: None,
            kde_on: false,
            kde_phones: Vec::new(),
            kde_pair: None,
            qs_on: false,
            qs_vis: (false, false),
            qs_devices: Vec::new(),
            qs_incoming: None,
            qs_pick: None,
            xfers: Vec::new(),
            xfer_log: Vec::new(),
            share_tab: 0,
            pair_qr: None,
            radios: Default::default(),
            cal_offset: 0,
            cal_sel: None,
            dismissed: Default::default(),
            mic_muted: None,
            dark: crate::quick::dark_mode(),
            tray: Vec::new(),
            panel_view: 0,
            wifi: None,
            bt: Vec::new(),
            wifi_busy: false,
            bt_busy: false,
            wifi_pw: None,
            wifi_note: None,
            bt_note: None,
            panel_scroll: 0.0,
            mixer: Vec::new(),
            awake: false,
            power_saver: crate::quick::power_saver(),
            focus_mode: 0,
            timer: Default::default(),
            stopwatch: Default::default(),
            apps: Vec::new(),
            apps_at: None,
            sys_hist: Default::default(),
            cpu_hot_since: None,
            cpu_alerted: false,
            servers: Vec::new(),
            dl: Default::default(),
            dl_seen: Default::default(),
            dl_ready: false,
            shots: Vec::new(),
            note_sel: 0,
            runs: Vec::new(),
            run_seq: 0,
            pkgs: Pkgs::default(),
            game: false,
            game_auto_on: false,
            saver: sys::battery_saver(),
            high_contrast: sys::high_contrast(),
            transparency: sys::transparency_enabled(),
            hold_shell: None,
            split: [Spring::new(0.0, 0.002), Spring::new(0.0, 0.002)],
            bubble_live: [None, None],
            expand_to: None,
            sampler_ms: 0,
            icon_req: Default::default(),
            mix_at: Instant::now(),
            glance_pt: (0, 0),
            swipe_acc: 0,
            swipe_at: Instant::now() - std::time::Duration::from_secs(5),
            events: Vec::new(),
            cal_status: String::new(),
            cal_fired: Vec::new(),
            cal_url_seen: String::new(),
            ignore_clip: false,
            copied: None,
            notes: Vec::new(),
            note_icons: HashMap::new(),
            privacy: sys::Privacy::default(),
            rest: 0,
            rest_armed: false,
            waving: false,
            preview_step: 0,
            face: std::array::from_fn(|i| Spring::new(crate::face::Expr::Neutral.target()[i], 0.002)),
            expr: crate::face::Expr::Neutral,
            pending_expr: None,
            caps_taps: Vec::new(),
            zfloat: Spring::new(1.0, 0.002),
            peek_demo: Vec::new(),
            blink: Spring::new(0.0, 0.002),
            pinned: false,
            queue: Default::default(),
            settings_win: None,
            dock: None,
            menubar: None,
        };
        // Grow from nothing on launch: the first spring is the hello animation.
        a.retarget();
        Ok(a)
    }

    /// Subscribe to every event source. Called once the window is live.
    /// Looks for a new version if the user allows it and the last look was a day ago; again in 6 h.
    fn check_updates(&mut self) {
        unsafe {
            SetTimer(Some(self.hwnd), T_UPDATE, 6 * 3600 * 1000, None);
        }
        let now = crate::store::now_ms() as u64;
        if self.store.settings.auto_update && now.saturating_sub(self.store.settings.update_checked) > 24 * 3600 * 1000 {
            self.store.settings.update_checked = now;
            self.store.save();
            crate::setup::check(self.hwnd.0 as isize);
        }
    }

    pub fn start(&mut self) {
        self.place();
        crate::corners::configure(&self.store.corners);
        crate::menubar::sync(self);
        self.check_updates();
        media::start();
        self.audio = sys::Audio::new();
        if let Some(a) = &self.audio {
            (self.volume, self.muted) = a.level();
        }
        self.power_since = Instant::now();
        sys::register_power(self.hwnd);
        if let Some(b) = crate::quick::read_brightness() {
            self.brightness = b as f32 / 100.0;
        }
        sys::watch_network();
        sys::watch_screenshots();
        if self.store.settings.smb_on {
            crate::smb::watch_inbox();
        }
        sys::hook_keyboard();
        sys::hook_foreground();
        self.watch_fullscreen();
        sys::register_drop(self.hwnd);
        unsafe {
            let _ = windows::Win32::System::DataExchange::AddClipboardFormatListener(self.hwnd);
        }
        crate::notify::start();
        sys::watch_privacy();
        sys::set_hotkey(self.hwnd, self.store.settings.hotkey);
        sys::set_ocr_hotkey(self.hwnd, self.store.settings.ocr);
        sys::set_ask_hotkey(self.hwnd, self.store.settings.ask_hotkey);
        self.caps = sys::caps_on();
        self.hkl = sys::fg_layout();
        sys::spawn_thumbs(self.store.shelf.iter().map(|p| (path_key(p), p.clone())).collect());
        if self.store.settings.share {
            self.set_share(true);
        }
        crate::downloads::watch();
        self.load_shots();
        self.sync_sampler();
        self.refresh_calendar(false);
        self.sync_nearby();
        sys::set_tray_icon(self.hwnd, self.store.settings.tray_icon);
        self.schedule();
        self.schedule_clock();
        self.check_fullscreen();
        crate::dock::sync(self);
    }

    // ---------------- geometry ----------------

    fn place(&mut self) {
        let mons = sys::monitors();
        self.mon = mons.get(self.store.settings.display as usize).or(mons.first()).copied().unwrap_or_else(primary_monitor);
        self.scale = monitor_scale(self.mon);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        unsafe {
            let _ = GetMonitorInfoW(self.mon, &mut mi);
        }
        let m = mi.rcMonitor;
        let (pw, ph) = ((MAX_W * self.scale).ceil() as i32, (MAX_H * self.scale).ceil() as i32);
        let x = m.left + (m.right - m.left - pw) / 2;
        let y = m.top + if self.store.settings.floating { (FLOAT_GAP * self.scale).round() as i32 } else { 0 };
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, y, pw, ph, SWP_NOACTIVATE);
        }
        let _ = self.gfx.resize(pw as u32, ph as u32);
        self.region = (0, 0, 0, 0);
        self.update_region(true);
        self.dirty = true;
    }

    pub fn page_size(&self, p: Page) -> (f32, f32) {
        use crate::theme::TOP;
        match p {
            Page::Media if self.lyrics_on && self.media.is_some() => (820.0, 232.0),
            // One width for every page: tabs stay put under the cursor, pages morph in height only.
            Page::Media => (PAGE_W, 204.0),
            // One row of tiles when it fits, two rows that scroll sideways when it doesn't.
            // The phone code gets room to be read from across a desk.
            Page::Shelf if self.show_qr => (PAGE_W, 278.0),
            Page::Shelf => (PAGE_W, if self.store.shelf.len() > crate::ui::SHELF_ONE_ROW { 300.0 } else { 214.0 }),
            Page::Clipboard => (PAGE_W, if self.clip_view().is_empty() { 262.0 } else { (TOP + 68.0 + self.clip_view().len() as f32 * 44.0 + 8.0).clamp(220.0, 320.0) }),
            Page::Focus => (PAGE_W, 236.0),
            Page::Todo => (PAGE_W, 270.0),
            Page::Calendar => (PAGE_W, 272.0),
            Page::Notifications => (PAGE_W, {
                let mut apps: Vec<&str> = self.visible_notes().map(|n| n.app.as_str()).collect();
                apps.sort_unstable();
                apps.dedup();
                if apps.is_empty() { 240.0 } else { (TOP + 26.0 + apps.len() as f32 * 54.0 + 6.0).clamp(180.0, 320.0) }
            }),
            Page::Launcher => (PAGE_W, 262.0),
            Page::Share => (PAGE_W, 312.0),
            Page::Monitor => (PAGE_W, 306.0),
            Page::Downloads => (PAGE_W, if self.dl.recent.is_empty() && self.dl.active.is_empty() { 240.0 } else { (TOP + 26.0 + self.dl.active.len().min(2) as f32 * 52.0 + self.dl.recent.len() as f32 * 44.0 + 8.0).clamp(180.0, 320.0) }),
            Page::Screenshots => (PAGE_W, 236.0),
            Page::Meetings => (PAGE_W, 244.0),
            Page::Notes => (PAGE_W, 284.0),
            Page::Developer => (PAGE_W, if self.servers.is_empty() { 240.0 } else { (TOP + 26.0 + self.servers.len() as f32 * 48.0 + 10.0).clamp(160.0, 320.0) }),
            Page::Workspaces => (PAGE_W, if self.store.workspaces.is_empty() { 240.0 } else { (TOP + 26.0 + self.store.workspaces.len() as f32 * 52.0 + 10.0).clamp(160.0, 320.0) }),
            Page::Gaming => (PAGE_W, 258.0),
            Page::Packages => (PAGE_W, 296.0),
            Page::Widgets => (PAGE_W, 226.0),
            Page::More => (PAGE_W, 300.0),
            Page::Ask => (PAGE_W, self.ask_height()),
            Page::Incoming => (PAGE_W, 154.0 + 19.0 * self.incoming_lines() as f32),
            Page::Pair => (PAGE_W, 244.0),
            Page::SendTo => (PAGE_W, 112.0 + 44.0 * self.qs_devices.len().clamp(1, 4) as f32),
            Page::Panel => (PAGE_W, if self.panel_view == 0 { crate::ui::PANEL_CONTROLS_H } else { 290.0 }),
        }
    }

    /// Ask page height: the input, plus the answer as far as it has typed out.
    pub fn ask_height(&self) -> f32 {
        // Below the header like every page: field, then the answer or the action chips.
        let base = crate::theme::TOP - 8.0 + 44.0 + 14.0;
        let k = &self.ask;
        if k.answer.is_empty() {
            return if k.busy { base + 28.0 } else { base + 80.0 }; // room for the action chips
        }
        if k.math {
            return base + 52.0;
        }
        let shown: String = k.answer.chars().take(k.shown as usize).collect();
        let fw = PAGE_W - 44.0;
        let mut h = if k.translate && !k.err {
            let cw = (fw - 24.0) / 2.0;
            self.gfx.text_wrapped(&shown, 0.0, 0.0, cw, 14.0, crate::gfx::REGULAR, [1.0; 4], false).max(self.gfx.text_wrapped(&k.query, 0.0, 0.0, cw, 14.0, crate::gfx::REGULAR, [1.0; 4], false))
        } else {
            self.gfx.text_wrapped(&shown, 0.0, 0.0, fw - 8.0, 14.0, crate::gfx::REGULAR, [1.0; 4], false)
        };
        h += 30.0; // copy row
        (base + 6.0 + h).min(MAX_H - 6.0)
    }

    /// Notifications shown on Today (those after the last "Clear").
    pub fn visible_notes(&self) -> impl Iterator<Item = &crate::notify::Note> {
        let cut = self.store.notes_cleared_at;
        self.notes.iter().filter(move |n| n.at_ms > cut && !self.dismissed.contains(&n.id))
    }

    /// The tab bar: favourite modules in the user's order (at most 8). Never empty.
    pub fn pages(&self) -> Vec<Page> {
        let mut v: Vec<Page> = Vec::new();
        for p in self.store.settings.tabs.iter().filter_map(|id| Page::from_id(id)) {
            if !v.contains(&p) && v.len() < 8 {
                v.push(p);
            }
        }
        if v.is_empty() { vec![Page::Media] } else { v }
    }

    pub fn playing(&self) -> bool {
        self.media.as_ref().is_some_and(|m| m.playing)
    }

    /// Drop thumbnails nothing shows any more (launcher icons of past searches, removed files).
    /// Keeps memory bounded in a long session; anything dropped is fetched again if needed.
    pub fn prune_thumbs(&mut self) {
        let mut keep: std::collections::HashSet<u64> = self.store.shelf.iter().chain(self.shots.iter()).map(|p| path_key(p)).collect();
        keep.extend(self.dl.recent.iter().map(|d| path_key(&d.path)));
        keep.extend(self.store.launcher_pins.iter().map(|id| path_key(&crate::launcher::shell_path(id))));
        keep.extend(self.launcher_items().iter().map(|a| path_key(&crate::launcher::shell_path(&a.id))));
        keep.extend(crate::dock::icon_keys(self));
        self.thumbs.retain(|k, _| keep.contains(k));
        self.icon_req.retain(|k| keep.contains(k));
    }

    /// Windows' "Animation effects" off means Reduced, whatever the profile.
    fn apply_motion(&mut self) {
        let os = sys::animations_enabled();
        anim::set_profile(if os { self.store.settings.motion } else { 3 });
        self.anim_ok = os && self.store.settings.motion != 3;
    }

    /// The closed notch's width (DIPs), whatever it shows right now: what the menu bar keeps clear.
    pub fn rest_width(&self) -> f32 {
        self.compact_size().0
    }

    pub fn target(&self) -> (f32, f32, f32) {
        if self.expanded {
            let (w, h) = self.page_size(self.page);
            // Open corners stop being a capsule (reference: 20–28 DIP); cards inside use 14,
            // concentric at a 14 DIP inset.
            (w, h, 28.0)
        } else {
            let (w, h) = self.compact_size();
            (w, h, h / 2.0)
        }
    }

    // ---------------- resting companion ----------------

    /// (rest stage, waving) as the pill should show it, including a preview.
    pub fn companion_state(&self) -> (u8, bool) {
        let n = crate::face::SHOWCASE.len() as u8;
        match self.preview_step {
            0 => (self.rest, self.waving),
            s if s < 3 + n => (1, false),
            s if s < 5 + n => (2, false),
            _ => (0, true),
        }
    }

    /// Is the companion's face on screen right now?
    pub fn face_visible(&self) -> bool {
        let (rest, waving) = self.companion_state();
        self.peek.is_none() && !self.expanded && (rest > 0 || waving)
    }

    /// Morph to an expression; with `hold_ms` it relaxes back afterwards.
    fn set_expr(&mut self, e: crate::face::Expr, hold_ms: u32) {
        use crate::face::Expr;
        self.expr = e;
        let (t, sp) = (e.target(), e.spring());
        for (s, v) in self.face.iter_mut().zip(t) {
            s.to(v, sp);
        }
        match e {
            Expr::Happy | Expr::Laugh | Expr::Stars => self.wobble.kick(140.0, anim::WOBBLE),
            Expr::Surprised | Expr::Dizzy => self.wobble.kick(-110.0, anim::WOBBLE),
            _ => {}
        }
        unsafe {
            if hold_ms > 0 {
                SetTimer(Some(self.hwnd), T_MOOD, hold_ms, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), T_MOOD);
            }
        }
        self.dirty = true;
    }

    /// The face it relaxes back to.
    fn rest_expr(&self) -> crate::face::Expr {
        if self.companion_state().0 >= 2 { crate::face::Expr::Doze } else { crate::face::Expr::Neutral }
    }

    /// Easter eggs: the companion reacts to what happens on the PC. Played now if the
    /// face is showing, or right after the peek the event brought up.
    fn react(&mut self, e: crate::face::Expr, hold_ms: u32) {
        if !self.store.settings.companion || self.rest != 1 || self.preview_step > 0 {
            return;
        }
        if self.peek.is_some() {
            self.pending_expr = Some((e, hold_ms));
        } else {
            self.set_expr(e, hold_ms);
        }
    }

    fn float_z(&mut self) {
        self.zfloat.snap(0.0);
        self.zfloat.to(1.0, anim::spring(1.8, 0.0));
    }

    pub fn previewing(&self) -> bool {
        self.preview_step > 0
    }

    pub fn preview_companion(&mut self) {
        self.preview_step = 1;
        self.set_expr(crate::face::Expr::Neutral, 0);
        unsafe {
            SetTimer(Some(self.hwnd), T_PREVIEW, 1100, None);
        }
        self.retarget();
    }

    /// Plays the charger plug-in peek (sweep from empty to the battery level).
    /// Plays every overlay through the real peek path, one after another.
    pub fn preview_peeks(&mut self) {
        let (has, pct, _) = self.battery;
        let mut v = vec![
            PeekKind::Volume,
            PeekKind::Brightness,
            PeekKind::Caps(true),
            PeekKind::Lang("English".into(), "EN".into()),
            PeekKind::Power { charging: true, pct: if has { pct } else { 80 } },
            PeekKind::LowBattery(15),
            PeekKind::Net { online: false, name: "Home Wi-Fi".into(), wifi: true },
            PeekKind::Net { online: true, name: "Home Wi-Fi".into(), wifi: true },
            PeekKind::Output("AirPods Pro".into()),
            PeekKind::Privacy { cam: true, app: "Camera".into() },
            PeekKind::Reminder("Stretch break".into()),
            PeekKind::Focus("Focus done · 5 min break".into()),
            PeekKind::Status(crate::theme::ic::DOWNLOAD, Tone::Good, "report.pdf".into(), "Downloaded".into()),
            PeekKind::Status(crate::theme::ic::BOLT, Tone::Bad, "Backup".into(), "Exit code 1".into()),
        ];
        if let Some(n) = self.notes.first() {
            v.push(PeekKind::Note(n.id));
        }
        if self.media.is_some() {
            v.push(PeekKind::Track);
        }
        v.reverse(); // pop() from the end
        self.peek_demo = v;
        self.next_demo_peek();
    }

    fn next_demo_peek(&mut self) {
        let Some(k) = self.peek_demo.pop() else {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), T_PEEKS);
            }
            return;
        };
        match &k {
            PeekKind::Volume | PeekKind::Brightness => {
                self.level.snap(0.25);
                self.level.to(0.7, anim::FADE);
            }
            PeekKind::Power { pct, .. } => {
                self.level.snap(0.0);
                self.level.to(*pct as f32 / 100.0, anim::spring(1.1, 0.0));
            }
            _ => {}
        }
        self.peek = None; // replace, don't queue
        self.peek(k, 1500);
        unsafe {
            SetTimer(Some(self.hwnd), T_PEEKS, 1700, None);
        }
    }

    /// Settings → "Preview lyrics": a short synthetic track through the *real* collapsed-lyrics
    /// path (same scheduling, line timer and roll animation). Real music always wins.
    pub fn preview_lyrics(&mut self) -> bool {
        if self.playing() && self.media.as_ref().is_some_and(|m| m.key != DEMO_KEY) {
            return false; // your own music is playing: its lyrics are already live
        }
        if self.media.as_ref().is_none_or(|m| m.key != DEMO_KEY) {
            self.demo_saved = Some((self.media.take(), self.lyrics.take(), self.lyrics_key));
        }
        let lines = [
            (0, "♪"),
            (1200, "Lyrics follow the music"),
            (3300, "line by line, in the collapsed notch"),
            (5600, "each new line rolls in as it's sung"),
            (8000, "and steps aside when you open it"),
            (10400, "♪"),
        ];
        self.lyrics = Some(Lyrics { key: DEMO_KEY, lines: lines.iter().map(|(t, s)| (*t, s.to_string())).collect() });
        self.lyrics_key = DEMO_KEY;
        let snap = Snap {
            title: "Lyrics preview".into(),
            artist: crate::APP_NAME.into(),
            app: crate::APP_NAME.into(),
            playing: true,
            pos_ms: 0,
            dur_ms: 12500,
            start_ticks: 0,
            at: Instant::now(),
            can_seek: false,
            key: DEMO_KEY,
            sessions: Vec::new(),
            source: String::new(),
        };
        self.on_media(Some(snap));
        unsafe {
            SetTimer(Some(self.hwnd), T_LYRIC_DEMO, 12500, None);
        }
        true
    }

    fn end_lyrics_demo(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), T_LYRIC_DEMO);
        }
        if self.media.as_ref().is_some_and(|m| m.key == DEMO_KEY) {
            let (media, lyrics, key) = self.demo_saved.take().unwrap_or((None, None, 0));
            self.lyrics = lyrics;
            self.lyrics_key = key;
            self.on_media(media);
        } else {
            self.demo_saved = None; // real music took over mid-demo
        }
    }

    pub fn preview_charging(&mut self) {
        let pct = if self.battery.0 { self.battery.1 } else { 80 };
        self.level.snap(0.0);
        self.level.to(pct as f32 / 100.0, anim::spring(1.1, 0.0));
        self.peek(PeekKind::Power { charging: true, pct }, 2600);
    }

    fn idle_pill(&self) -> bool {
        !self.expanded && self.peek.is_none() && !self.focus.active() && !self.playing() && !self.inside && self.store.settings.companion
    }

    /// Arms/disarms the "fall asleep" timers. Eyes after 45 s idle, doze after 4 more minutes.
    fn companion(&mut self) {
        if self.preview_step > 0 {
            return;
        }
        // A peek only hides the face for a moment; real activity (opening, hovering,
        // music, focus) wakes it up.
        // Only while the notch is on screen: with it turned off the face is never seen, and its
        // blinks and glances would wake the UI thread for frames that draw nothing.
        let shown = self.store.settings.notch || self.summoned;
        let calm = shown && !self.expanded && !self.focus.active() && !self.playing() && !self.inside && self.store.settings.companion;
        unsafe {
            if !calm {
                if self.rest != 0 || self.rest_armed {
                    self.rest = 0;
                    self.rest_armed = false;
                    let _ = KillTimer(Some(self.hwnd), T_REST);
                    let _ = KillTimer(Some(self.hwnd), T_BLINK);
                }
            } else if self.idle_pill() && self.rest == 0 && !self.waving && !self.rest_armed {
                self.rest_armed = true;
                SetTimer(Some(self.hwnd), T_REST, 45_000, None);
            }
        }
    }

    /// Returning user: the companion waves hello, then the clock comes back.
    fn wake(&mut self) {
        if self.rest > 0 {
            self.rest = 0;
            self.rest_armed = false;
            self.waving = true;
            self.set_expr(crate::face::Expr::Wave, 0);
            self.wobble.kick(180.0, anim::WOBBLE);
            unsafe {
                let _ = KillTimer(Some(self.hwnd), T_REST);
                let _ = KillTimer(Some(self.hwnd), T_BLINK);
                SetTimer(Some(self.hwnd), T_WAVE, 1500, None);
            }
        }
    }

    /// The companion looks toward the cursor if it moved since the last glance. Read on the
    /// blink timer only (never polled), so it costs nothing between blinks.
    fn glance_at_cursor(&mut self) -> bool {
        let mut pt = POINT::default();
        let mut wr = RECT::default();
        unsafe {
            if GetCursorPos(&mut pt).is_err() || GetWindowRect(self.hwnd, &mut wr).is_err() {
                return false;
            }
        }
        if (pt.x - self.glance_pt.0).abs() + (pt.y - self.glance_pt.1).abs() < 60 {
            return false;
        }
        self.glance_pt = (pt.x, pt.y);
        let cx = (wr.left + wr.right) as f32 / 2.0;
        let dx = (pt.x as f32 - cx) / (self.scale * 500.0);
        let gx = dx.clamp(-1.0, 1.0);
        let gy = if pt.y > wr.top + (60.0 * self.scale) as i32 { 0.8 } else { 0.0 };
        self.expr = if gx < 0.0 { crate::face::Expr::LookLeft } else { crate::face::Expr::LookRight };
        let sp = anim::spring(0.36, 0.18);
        self.face[crate::face::GX].to(gx, sp);
        self.face[crate::face::GY].to(gy, sp);
        unsafe {
            SetTimer(Some(self.hwnd), T_MOOD, 1400, None);
        }
        self.dirty = true;
        true
    }

    fn schedule_blink(&mut self) {
        let jitter = (self.born.elapsed().as_nanos() % 3500) as u32;
        unsafe {
            SetTimer(Some(self.hwnd), T_BLINK, 2500 + jitter, None);
        }
    }

    pub fn retarget(&mut self) {
        self.companion();
        let (tw, th, tr) = self.target();
        let growing = th > self.h.target + 0.5 || tw > self.w.target + 0.5;
        let (pw, ph) = if self.expanded {
            (anim::EXPAND_W, anim::EXPAND)
        } else if self.inside && self.peek.is_none() && growing {
            (anim::HOVER, anim::HOVER)
        } else if self.peek.is_some() && growing {
            (anim::ALERT, anim::ALERT)
        } else {
            (anim::COLLAPSE, anim::COLLAPSE)
        };
        // Chips: secondary activities grow in with the alert spring, leave without bounce.
        let chips = self.chips();
        for i in 0..2 {
            match chips.get(i) {
                Some(l) => {
                    self.bubble_live[i] = Some(*l);
                    self.split[i].to(1.0, anim::ALERT);
                }
                None => self.split[i].to(0.0, anim::MERGE),
            }
        }
        // While closing, the shell holds until the content has started to leave.
        if self.hold_shell.is_none() {
            self.w.to(tw, pw);
            self.h.to(th, ph);
            self.r.to(tr, ph);
        }
        let id = self.compact_identity();
        if id != self.compact_id {
            self.compact_id = id;
            self.cfade.snap(0.0);
            self.cfade.to(1.0, anim::SLOW_FADE);
            self.pop.snap(0.55);
            self.pop.to(1.0, anim::POP);
        }
        // A module that isn't a tab lights the More slot at the end of the row.
        let tabs = self.pages();
        let ti = tabs.iter().position(|p| *p == self.page).unwrap_or(tabs.len()) as f32 * crate::ui::TAB_STRIDE;
        if !self.expanded || self.reveal.value < 0.05 {
            self.tab_x.snap(ti);
        } else {
            self.tab_x.to(ti, anim::BOUNCY);
        }
        self.play_morph.to(if self.playing() { 1.0 } else { 0.0 }, anim::SNAPPY);
        // Reduced motion still moves (critically damped, see anim::profiled); only the
        // decorative pop of a changed activity is skipped.
        if !self.anim_ok {
            self.pop.snap(1.0);
        }
        self.update_region(false);
        self.update_tick();
        self.dirty = true;
    }

    /// Window region = hit area. While animating it covers the larger of the
    /// current and target shape (+ overshoot); exact once settled.
    fn update_region(&mut self, exact: bool) {
        let (w, h) = if exact {
            (self.w.target, self.h.target)
        } else {
            (self.w.value.max(self.w.target * 1.1), self.h.value.max(self.h.target * 1.12))
        };
        let w = (w + FLARE * 2.0 + 2.0).min(MAX_W);
        let h = (h + 1.0).min(MAX_H);
        let s = self.scale;
        let rect = (((CX - w / 2.0) * s).floor() as i32, 0, ((CX + w / 2.0) * s).ceil() as i32, (h * s).ceil() as i32);
        if rect == self.region {
            return;
        }
        let grows = rect.0 < self.region.0 || rect.2 > self.region.2 || rect.3 > self.region.3;
        if !exact && !grows && self.region.2 > 0 {
            return; // keep the bigger region until the animation settles
        }
        self.region = rect;
        unsafe {
            let rgn = CreateRectRgn(rect.0, rect.1, rect.2, rect.3);
            SetWindowRgn(self.hwnd, Some(rgn), false); // system owns rgn now
        }
    }

    pub fn shape_rect(&self) -> [f32; 4] {
        let w = self.w.value;
        [CX - w / 2.0 - FLARE + self.wobble.value, 0.0, w + FLARE * 2.0, self.h.value]
    }

    /// Which activity chip (if any) is at x (DIPs in the window), for a click on the closed notch.
    fn chip_at(&self, x: f32) -> Option<usize> {
        let x_end = CX + self.w.value / 2.0 + self.wobble.value;
        let room = crate::ui::chip_room([self.split[0].value, self.split[1].value]);
        (0..2).find(|&i| self.split[i].value > 0.6 && (x - crate::ui::chip_center(x_end, room, i)).abs() <= crate::ui::CHIP_STEP / 2.0)
    }

    // ---------------- frame loop ----------------

    fn springs(&mut self) -> [&mut Spring; 18] {
        let [s0, s1] = &mut self.split;
        [
            &mut self.w, &mut self.h, &mut self.r, &mut self.reveal, &mut self.cfade, &mut self.pfade, &mut self.level,
            &mut self.wobble, &mut self.lscroll, &mut self.tab_x, &mut self.pop, &mut self.play_morph, &mut self.blink,
            &mut self.zfloat, &mut self.shelf_x, &mut self.shots_x, s0, s1,
        ]
    }

    pub fn needs_frame(&mut self) -> bool {
        self.dirty
            || self.hold_shell.is_some()
            || self.springs().iter().any(|s| !s.settled())
            || self.scrolls.values().any(|s| !s.settled())
            || self.fx.values().any(|f| !f.hover.settled() || !f.press.settled())
            || self.rolls.borrow().values().any(|r| r.start.elapsed().as_secs_f32() < ROLL_SECS)
            || crate::settings::needs_frame(self)
            || crate::dock::needs_frame(self)
            || crate::menubar::needs_frame(self)
            || crate::mbpanel::needs_frame(self)
            || self.face.iter().any(|s| !s.settled())
            || (self.face_visible() && (self.face[crate::face::BOUNCE].value > 0.02 || self.face[crate::face::SPIN].value > 0.02 || self.face[crate::face::STAR].value > 0.02 || self.face[crate::face::TEAR].value > 0.02))
            || (self.expanded && self.page == Page::Ask && (self.ask.busy || (self.ask.shown as usize) < self.ask.answer.chars().count()))
    }

    pub fn hov(&self, a: Act) -> f32 {
        self.fx.get(&a).map_or(0.0, |f| f.hover.value)
    }

    pub fn prs(&self, a: Act) -> f32 {
        self.fx.get(&a).map_or(0.0, |f| f.press.value)
    }

    /// Hover fades in fast and out softly; press sinks quickly and releases
    /// with a bouncy overshoot (the "pop").
    fn step_fx(&mut self, dt: f32) {
        for a in self.hot.into_iter().chain(self.press.map(|p| p.0)) {
            self.fx.entry(a).or_insert_with(|| Fx { hover: Spring::new(0.0, 0.002), press: Spring::new(0.0, 0.002) });
        }
        let (hot, pressed) = (self.hot, self.press.map(|p| p.0));
        for (a, f) in self.fx.iter_mut() {
            let h = (hot == Some(*a)) as u8 as f32;
            f.hover.to(h, if h > 0.0 { anim::INTERACTIVE } else { anim::spring(0.32, 0.0) });
            if pressed == Some(*a) {
                f.press.to(1.0, anim::spring(0.12, 0.0));
            } else if f.press.target > 0.0 {
                f.press.to(0.0, anim::spring(0.34, 0.22)); // one soft pop back, no wobble
            }
            f.hover.step(dt);
            f.press.step(dt);
        }
        self.fx.retain(|_, f| !(f.hover.settled() && f.press.settled() && f.hover.value == 0.0 && f.press.value == 0.0));
    }

    /// (old text, new text, eased progress 0..1) for a rolling-digit transition.
    pub fn roll(&self, key: &'static str, text: &str) -> (String, String, f32) {
        let mut rolls = self.rolls.borrow_mut();
        let r = rolls.entry(key).or_insert_with(|| Roll { from: text.to_string(), to: text.to_string(), start: Instant::now() - std::time::Duration::from_secs(5) });
        if r.to != text {
            r.from = std::mem::replace(&mut r.to, text.to_string());
            r.start = Instant::now();
        }
        let t = (r.start.elapsed().as_secs_f32() / ROLL_SECS).min(1.0);
        (r.from.clone(), r.to.clone(), 1.0 - (1.0 - t).powi(3))
    }

    /// Why a frame is being drawn (PIKO_TRACE histogram, message 0xFFFE): a bit per reason.
    fn frame_reasons(&mut self) -> usize {
        let mut m = 0;
        m |= self.dirty as usize;
        m |= (self.springs().iter().any(|s| !s.settled()) as usize) << 1;
        m |= (self.scrolls.values().any(|s| !s.settled()) as usize) << 2;
        m |= (self.fx.values().any(|f| !f.hover.settled() || !f.press.settled()) as usize) << 3;
        m |= (self.rolls.borrow().values().any(|r| r.start.elapsed().as_secs_f32() < ROLL_SECS) as usize) << 4;
        m |= (crate::settings::needs_frame(self) as usize) << 5;
        m |= (self.face.iter().any(|s| !s.settled()) as usize) << 6;
        m |= (crate::dock::needs_frame(self) as usize) << 7;
        m
    }

    pub fn frame(&mut self) {
        // Menus open in the app's theme (cheap: a few numbers).
        crate::menu::set_look(crate::dock::theme::menu_look(self));
        if self.hold_shell.is_some_and(|t| Instant::now() >= t) {
            self.hold_shell = None;
            self.retarget();
        }
        if tracing() {
            let r = self.frame_reasons();
            trace_slow(0xFFFE, r, 0.0);
        }
        let now = Instant::now();
        let raw = (now - self.last_frame).as_secs_f32();
        self.last_frame = now;
        // The first frame after idle must advance by one vsync, not by the idle gap:
        // otherwise every open/close starts with a ~30 ms jump instead of a smooth launch.
        let dt = if !self.was_moving || raw > 0.05 {
            self.frame_dt
        } else {
            if raw < 0.025 {
                self.frame_dt += (raw - self.frame_dt) * 0.1;
            }
            raw.min(1.0 / 30.0)
        };
        for s in self.springs() {
            s.step(dt);
        }
        for s in self.scrolls.values_mut() {
            s.step(dt);
        }
        // "Still moving" is judged *after* the step: the frame that lands an animation must
        // also shrink the click region, because no further frame will come to do it.
        let moving = self.springs().iter().any(|s| !s.settled());
        for s in self.face.iter_mut() {
            s.step(dt);
        }
        self.step_fx(dt);
        if self.prev_page.is_some() && self.pfade.value > 0.98 {
            self.prev_page = None;
        }
        self.follow_lyrics();
        self.type_out(dt);
        let t0 = Instant::now();
        if !self.hidden && crate::ui::draw(self) && self.gfx.end().is_err() {
            self.recover_device();
        }
        // The level meter runs only while the equaliser is visible.
        let bars = self.gfx.bars_on.get() && !self.hidden;
        if bars != self.meter_on {
            self.meter_on = bars;
            unsafe {
                if bars {
                    SetTimer(Some(self.hwnd), T_METER, METER_MS, None);
                } else {
                    let _ = KillTimer(Some(self.hwnd), T_METER);
                    self.eq = [0.0; 5];
                }
            }
        }
        trace_frame(dt, t0.elapsed().as_secs_f32(), self.h.value, moving);
        trace_slow(0xFFFF, (self.hidden as usize) * 2 + moving as usize, 0.0); // frames, by (hidden, moving)
        self.was_moving = moving;
        crate::settings::frame(self, dt);
        crate::dock::frame(self);
        crate::menubar::frame(self);
        crate::mbpanel::frame(self);
        self.dirty = false;
        if !moving {
            self.update_region(true);
        }
    }

    fn recover_device(&mut self) {
        let (pw, ph) = ((MAX_W * self.scale).ceil() as u32, (MAX_H * self.scale).ceil() as u32);
        if let Ok(g) = Gfx::new(self.hwnd, pw, ph) {
            self.gfx = g;
            // GPU bitmaps belonged to the old device: rebuild from CPU pixels.
            if let Some(a) = self.art.take() {
                self.art = Some(Image::new(a.w, a.h, a.px));
            }
            for img in self.thumbs.values_mut() {
                *img = Image::new(img.w, img.h, std::mem::take(&mut img.px));
            }
            self.dirty = true;
        }
    }

    fn follow_lyrics(&mut self) {
        if !(self.expanded && self.lyrics_on && self.page == Page::Media) {
            return;
        }
        let (Some(l), Some(m)) = (&self.lyrics, &self.media) else { return };
        let idx = l.active(m.position() + 250).unwrap_or(0) as f32 * crate::ui::LYRIC_LINE;
        if (self.lscroll.target - idx).abs() > 0.5 {
            self.lscroll.to(idx, anim::SCROLL);
        }
    }

    pub fn panel_busy(&self) -> bool {
        match self.panel_view {
            1 => self.wifi_busy,
            2 => self.bt_busy,
            _ => false,
        }
    }

    /// Repaint cadence while something time-based is visible. Off otherwise.
    fn update_tick(&mut self) {
        let decorative = self.anim_ok && !self.saver && !self.power_saver;
        let want = if self.expanded {
            if self.page == Page::Media && decorative && self.playing() {
                16 // the progress wave flows at display rate
            } else if self.page == Page::Focus && self.stopwatch.running() {
                50 // tenths of a second
            } else if (self.page == Page::Focus && (self.focus.running() || self.timer.running()))
                || (self.page == Page::Panel && self.anim_ok && self.panel_busy())
                || (self.runs_busy() && matches!(self.page, Page::Packages | Page::Developer))
                || (self.page == Page::Downloads && !self.dl.active.is_empty() && self.anim_ok)
                || (self.page == Page::Share && !self.xfers.is_empty())
            {
                33
            } else if (self.page == Page::Media && self.playing()) || (self.page == Page::Meetings && self.meeting_now().is_some()) {
                1000 // seconds that move (track position, meeting time left)
            } else {
                0 // the header clock shows minutes: the minute timer (T_CLOCK) keeps it exact
            }
        } else if self.peek.is_none() && self.live_ticks() {
            if decorative { 50 } else { 1000 } // breathing ring / ticking digits
        } else {
            0
        };
        if want != self.tick_ms {
            self.tick_ms = want;
            unsafe {
                if want == 0 {
                    let _ = KillTimer(Some(self.hwnd), T_TICK);
                } else {
                    SetTimer(Some(self.hwnd), T_TICK, want, None);
                }
            }
        }
    }

    // ---------------- open / close ----------------

    fn expand(&mut self) {
        if self.hidden {
            self.pinned = false; // nothing opened, so nothing to keep open
        }
        if self.expanded || self.hidden {
            return;
        }
        // Open where the eye already is: a clicked bubble, the peek's page, else the primary
        // live activity's.
        if let Some(p) = self.expand_to.take() {
            self.page = p;
        } else if let Some(p) = &self.peek {
            if let Some(to) = peek_page(&p.kind) {
                self.page = to;
            }
        } else if let Some(to) = self.live().first().map(|l| l.page().unwrap_or(self.run_page())) {
            self.page = to;
        }
        self.peek = None;
        self.expanded = true;
        self.hold_shell = None;
        self.reveal.to(1.0, anim::REVEAL);
        self.pfade.snap(1.0);
        self.prev_page = None;
        if self.page.transient() {
            self.page = Page::from_id(&self.store.last_page).unwrap_or(self.pages()[0]);
        }
        self.page_opened(self.page);
        self.maybe_fetch_lyrics();
        self.retarget();
    }

    fn collapse(&mut self) {
        self.pinned = false; // a pin lasts while open; left set, the next hover-open would never close
        if !self.expanded {
            return;
        }
        if let Some((id, ..)) = self.ls_incoming.take() {
            crate::localsend::decide(id, false, false); // closed without answering = decline
        }
        if let Some(q) = self.qs_incoming.take() {
            crate::quickshare::decide(q.id, false);
        }
        if self.qs_pick.take().is_some() {
            crate::quickshare::browse(false); // the picker closed: stop the beacon and the search
        }
        if let Some((id, _)) = self.kde_pair.take() {
            crate::kdeconnect::answer_pair(&id, false);
        }
        self.expanded = false;
        self.edit.focused = false;
        self.scrub = None;
        self.press = None;
        self.hot = None;
        self.confirm = None;
        // Content out first (content.out), then the shell (released in `frame`).
        self.reveal.to(0.0, anim::CONTENT_OUT);
        self.hold_shell = Some(Instant::now() + SHELL_DELAY);
        if self.summoned {
            // Turned off: gone once the panel has folded back up into the top of the screen.
            unsafe { SetTimer(Some(self.hwnd), T_UNSUMMON, 420, None) };
        }
        self.page_closed(self.page);
        self.retarget();
        self.next_queued();
    }

    pub(crate) fn maybe_collapse(&mut self) {
        if !self.inside && !self.pinned && !self.edit.focused && self.press.is_none()
            && !self.dragging_files && !crate::tray::menu_active() && !crate::menu::is_open()
        {
            self.collapse();
        }
    }

    pub fn set_page(&mut self, p: Page) {
        if p == self.page {
            return;
        }
        self.page_closed(self.page);
        // Navigating leaves a text field (its draft is kept), never a running operation.
        if self.edit.focused {
            self.set_field(Field::None);
        }
        self.prev_page = Some(self.page);
        self.page = p;
        self.confirm = None;
        if !p.transient() && p != Page::More {
            self.store.last_page = p.id().to_string();
            self.store.save();
        }
        self.page_opened(p);
        self.pfade.snap(0.0);
        self.pfade.to(1.0, anim::SLOW_FADE);
        self.hot = None;
        self.maybe_fetch_lyrics();
        self.retarget();
    }

    // ---------------- peeks ----------------

    // ---------------- scheduling ----------------

    fn schedule(&mut self) {
        let now = now_ms();
        let mut next: Option<i64> = self.focus.ends_at;
        let mut consider = |t: i64| next = Some(next.map_or(t, |n| n.min(t)));
        for t in &self.store.todos {
            if let (false, false, Some(d)) = (t.done, t.notified, t.due) {
                consider(d);
            }
        }
        if self.timer.running() {
            consider(now + self.timer.left(Instant::now()));
        }
        let lead = self.store.settings.cal_remind_min as i64 * 60_000;
        if self.store.settings.cal_remind_min > 0 {
            for e in self.events.iter().filter(|e| !e.all_day && e.start - lead > now - 1000) {
                if !self.cal_fired.iter().any(|(s, t)| *s == e.start && *t == e.title) {
                    consider(e.start - lead);
                }
            }
        }
        unsafe {
            let _ = KillTimer(Some(self.hwnd), T_SCHED);
            if let Some(t) = next {
                let ms = (t - now).clamp(50, i32::MAX as i64) as u32;
                SetTimer(Some(self.hwnd), T_SCHED, ms, None);
            }
        }
    }

    /// One wake per minute boundary so the idle clock stays exact; nothing in between.
    fn schedule_clock(&mut self) {
        let ms = 60_000 - (now_ms() % 60_000) as u32 + 20;
        unsafe {
            SetTimer(Some(self.hwnd), T_CLOCK, ms, None);
        }
    }

    fn check_due(&mut self) {
        let now = now_ms();
        if self.store.settings.cal_remind_min > 0 {
            let lead = self.store.settings.cal_remind_min as i64 * 60_000;
            let due: Vec<crate::calendar::Event> = self
                .events
                .iter()
                .filter(|e| !e.all_day && e.start - lead <= now && e.start > now - 60_000)
                .filter(|e| !self.cal_fired.iter().any(|(s, t)| *s == e.start && *t == e.title))
                .cloned()
                .collect();
            for e in due {
                let mins = ((e.start - now) as f64 / 60_000.0).round() as i64;
                self.cal_fired.push((e.start, e.title.clone()));
                self.peek(PeekKind::Event(e.title, if mins <= 0 { "Now".into() } else { format!("in {mins} min") }), 5000);
            }
            self.cal_fired.retain(|(s, _)| *s > now - 86_400_000);
        }
        let cfg = self.store.focus;
        if let Some(ev) = self.focus.tick(&cfg, now) {
            let msg = match ev {
                FocusEvent::FocusDone { long: true } => format!("Focus done · {} min long break", cfg.long_min),
                FocusEvent::FocusDone { long: false } => format!("Focus done · {} min break", cfg.short_min),
                FocusEvent::BreakDone => format!("Break over · round {} ready", self.focus.round),
            };
            self.peek(PeekKind::Focus(msg), 5000);
        }
        let mut changed = false;
        let mut due = Vec::new();
        for t in self.store.todos.iter_mut() {
            if !t.done && !t.notified && t.due.is_some_and(|d| d <= now) {
                t.notified = true;
                due.push(t.text.clone());
                changed = true;
            }
        }
        if let Some(text) = due.pop() {
            self.peek(PeekKind::Reminder(text), 7000);
        }
        if self.timer.finished(Instant::now()) {
            let len = store::hmmss(self.timer.total_ms);
            self.peek(PeekKind::Focus(format!("Timer done · {len}")), 8000);
            self.react(crate::face::Expr::Stars, 2400);
        }
        if changed {
            self.store.save();
        }
        self.schedule();
        self.retarget();
    }

    // ---------------- actions ----------------

    fn hit(&self, x: f32, y: f32) -> Option<Act> {
        self.hits.iter().rev().find(|(r, _)| x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3]).map(|h| h.1)
    }

    fn hit_rect(&self, a: Act) -> Option<[f32; 4]> {
        self.hits.iter().find(|h| h.1 == a).map(|h| h.0)
    }

    fn activate(&mut self, act: Act, x: f32) {
        if let Some(f) = self.fx.get_mut(&act) {
            f.press.vel -= 5.0; // extra spring on release = tactile "pop"
        }
        // Destructive actions take two clicks: the first arms ("Confirm?"), the second acts.
        if act.destructive() && self.confirm != Some(act) {
            self.confirm = Some(act);
            unsafe {
                SetTimer(Some(self.hwnd), T_CONFIRM, 3000, None);
            }
            self.dirty = true;
            return;
        }
        self.confirm = None;
        let now = now_ms();
        let cfg = self.store.focus;
        if self.activate_module(act) {
            self.update_tick();
            self.retarget();
            self.dirty = true;
            return;
        }
        match act {
            Act::Tab(p) => self.set_page(p),
            Act::Toggle => {
                if let Some(m) = &mut self.media {
                    // Optimistic: flip now, the session event confirms.
                    m.pos_ms = m.position();
                    m.at = Instant::now();
                    m.playing = !m.playing;
                }
                media::command(media::Cmd::Toggle);
                self.retarget();
            }
            Act::Next => media::command(media::Cmd::Next),
            Act::Prev => media::command(media::Cmd::Prev),
            Act::Seek => {
                if let (Some(r), Some(m)) = (self.hit_rect(Act::Seek), &mut self.media) {
                    // The hit box is padded 8 DIP each side; map against the visible bar
                    // so the seek lands exactly where the scrub knob was drawn.
                    let f = ((x - r[0] - 8.0) / (r[2] - 16.0)).clamp(0.0, 1.0);
                    let ms = (f * m.dur_ms as f32) as i64;
                    m.pos_ms = ms;
                    m.at = Instant::now();
                    media::command(media::Cmd::Seek(ms, m.start_ticks));
                }
            }
            Act::Line(ms) => {
                if let Some(m) = &mut self.media {
                    m.pos_ms = ms;
                    m.at = Instant::now();
                    media::command(media::Cmd::Seek(ms, m.start_ticks));
                }
            }
            Act::Lyrics => {
                self.lyrics_on = !self.lyrics_on;
                self.lscroll.snap(self.lscroll.target);
                self.maybe_fetch_lyrics();
                self.retarget();
            }
            Act::ShelfItem(i) => {
                if let Some(p) = self.store.shelf.get(i) {
                    if crate::share::is_risky_download(p) {
                        sys::reveal(p); // never run a program a phone sent
                    } else {
                        sys::open_path(p);
                    }
                }
            }
            Act::ShelfRemove(i) => {
                if i < self.store.shelf.len() {
                    let p = self.store.shelf.remove(i);
                    self.thumbs.remove(&path_key(&p));
                    self.store.save();
                    self.share_sync();
                }
            }
            Act::ShelfClear => {
                self.store.shelf.clear();
                self.thumbs.clear();
                self.store.save();
                self.share_sync();
            }
            Act::Note(id) => {
                if let Some(n) = self.notes.iter().find(|n| n.id == id) {
                    if crate::notify::open_app(&n.aumid) {
                        self.collapse();
                    }
                }
            }
            Act::Phone => {
                if self.share_url.is_none() {
                    self.set_share(true);
                    self.show_qr = true;
                } else {
                    self.show_qr = !self.show_qr;
                }
            }
            Act::PhoneStop => {
                self.set_share(false);
                self.show_qr = false;
            }
            Act::Clip(i) => {
                if let Some(text) = self.clip_view().get(i).map(|c| c.0.clone()) {
                    self.ignore_clip = sys::write_clipboard(self.hwnd, &text);
                    self.copied = Some((i, now));
                    unsafe {
                        SetTimer(Some(self.hwnd), T_TICK + 100, 1200, None);
                    }
                }
            }
            Act::FocusToggle => {
                self.focus.toggle(&cfg, now);
                self.schedule();
            }
            Act::FocusSkip => {
                self.focus.advance(&cfg, now);
                self.schedule();
            }
            Act::FocusReset => {
                self.focus.reset();
                self.schedule();
            }
            Act::Join(i) => {
                if let Some(url) = self.upcoming_events(now).get(i).and_then(|e| e.join.clone()) {
                    if url.starts_with("https://") {
                        sys::open_path(&url);
                        self.collapse();
                    }
                }
            }
            Act::AskProvider => {
                let have = self.providers_with_keys();
                if let Some(i) = have.iter().position(|p| p.index() == self.ask.provider) {
                    self.ask.provider = have[(i + 1) % have.len()].index();
                } else if let Some(p) = have.first() {
                    self.ask.provider = p.index();
                }
            }
            Act::OpenAsk => self.open_ask(),
            Act::LsDecide(d) => self.ls_decide(d),
            Act::QsDecide(ok) => {
                if let Some(q) = self.qs_incoming.take() {
                    crate::quickshare::decide(q.id, ok);
                }
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), T_LS);
                }
                self.collapse();
            }
            Act::DropSend => {}
            Act::XferCancel(i) => {
                if let Some(x) = self.xfers.get(i as usize).filter(|x| x.id != LS_XFER) {
                    crate::quickshare::cancel(x.id);
                }
            }
            Act::QsSend(i) => {
                if let (Some(d), Some(what)) = (self.qs_devices.get(i as usize).cloned(), self.qs_pick.take()) {
                    crate::quickshare::send(d, what);
                }
                crate::quickshare::browse(false);
                self.collapse();
            }
            Act::CalMonth(d) => {
                if d == 0 {
                    self.cal_offset = 0;
                    self.cal_sel = None;
                } else {
                    self.cal_offset += d as i64;
                    self.cal_sel = None;
                }
                self.roll_page();
            }
            Act::CalDay(d) => {
                let (y, m) = self.cal_month();
                self.cal_sel = Some((y, m, d as i64));
            }
            Act::NoteDismiss(id) => {
                if let Some(app) = self.notes.iter().find(|n| n.id == id).map(|n| n.app.clone()) {
                    let ids: Vec<u32> = self.notes.iter().filter(|n| n.app == app).map(|n| n.id).collect();
                    self.dismissed.extend(ids);
                }
            }
            Act::Panel => {
                if self.page == Page::Panel {
                    let back = Page::from_id(&self.store.last_page).filter(|p| *p != Page::Panel).unwrap_or(self.pages()[0]);
                    self.set_page(back);
                } else {
                    self.set_page(Page::Panel);
                }
            }
            Act::Quick(n) => self.quick_toggle(n),
            Act::QSlider(k) => self.quick_slide(k, x),
            Act::PanelView(v) => {
                self.panel_view = v;
                self.panel_scroll = 0.0;
                self.wifi_note = None;
                self.wifi_pw = None;
                self.edit = Editor::default();
                match v {
                    1 => {
                        self.wifi_busy = true;
                        crate::conn::scan_wifi();
                    }
                    2 if !self.bt_busy => {
                        self.bt_busy = true;
                        self.bt_note = None;
                        crate::conn::list_bt(false);
                    }
                    3 => crate::tray::scan(),
                    4 => sys::read_mixer(),
                    _ => {}
                }
                self.retarget();
                self.roll_page();
            }
            Act::WifiScan => {
                self.wifi_busy = true;
                crate::conn::scan_wifi();
            }
            Act::WifiNet(i) => {
                if let Some(Ok(list)) = &self.wifi {
                    if let Some(n) = list.get(i as usize) {
                        if !n.connected {
                            self.wifi_note = Some(format!("Joining {}…", n.ssid));
                            crate::conn::join_wifi(n.ssid.clone(), None);
                        }
                    }
                }
            }
            Act::BtScan if !self.bt_busy => {
                self.bt_busy = true;
                self.bt_note = Some("Looking for nearby devices…".into());
                crate::conn::list_bt(true);
            }
            Act::BtDev(i) if !self.bt_busy => {
                if let Some(d) = self.bt.get(i).cloned() {
                    if d.paired {
                        crate::conn::open_bt_settings(); // Windows connects paired devices
                    } else {
                        self.bt_busy = true;
                        self.bt_note = Some(format!("Pairing {}…", d.name));
                        crate::conn::pair_bt(d.id, d.name);
                    }
                }
            }
            Act::BtScan | Act::BtDev(_) => {}
            Act::ConnSettings => {
                if self.panel_view == 1 {
                    crate::conn::open_wifi_settings()
                } else {
                    crate::conn::open_bt_settings()
                }
            }
            Act::Tray(i) => {
                if let (Some((name, exe, _)), Some([left, ..])) = (self.tray.get(i as usize), self.hit_rect(act)) {
                    // Popups the app opens land just below the notch, like the right-click menu.
                    let mut anchor = POINT { x: (left * self.scale).round() as i32, y: ((self.h.target + 6.0) * self.scale).round() as i32 };
                    if unsafe { windows::Win32::Graphics::Gdi::ClientToScreen(self.hwnd, &mut anchor) }.as_bool() {
                        crate::tray::activate(name.clone(), exe.clone(), anchor, false);
                    }
                }
            }
            Act::Close => {
                self.collapse();
            }
            Act::KdePair(ok) => {
                if let Some((id, _)) = self.kde_pair.take() {
                    crate::kdeconnect::answer_pair(&id, ok);
                }
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), T_LS);
                }
                self.collapse();
            }
            Act::AskCopy => {
                let text = self.ask.answer.trim_start_matches("= ").to_string();
                self.ignore_clip = false;
                sys::write_clipboard(self.hwnd, &text);
                self.ask.copied_at = now;
                unsafe {
                    SetTimer(Some(self.hwnd), T_TICK + 100, 1200, None);
                }
            }
            Act::AskInput => self.set_field(Field::Ask),
            Act::TodoInput => self.set_field(Field::Todo),
            Act::TodoCheck(i) => {
                if let Some(t) = self.store.todos.get_mut(i) {
                    t.done = !t.done;
                    self.store.save();
                    self.schedule();
                }
            }
            Act::NotesClear => {
                crate::notify::clear(); // works when Windows allows it...
                self.store.notes_cleared_at = now; // ...and Piko hides them either way
                self.store.save();
            }
            Act::OpenSettings => crate::defer(crate::Deferred::OpenSettings),
            Act::TodoDelete(i)
                if i < self.store.todos.len() => {
                    self.store.todos.remove(i);
                    self.store.save();
                    self.schedule();
                }
            _ => {} // module actions are handled by `activate_module`
        }
        self.update_tick();
        self.dirty = true;
    }

    fn commit_todo(&mut self) {
        let raw: String = self.edit.text.iter().collect();
        self.edit = Editor { focused: true, ..Default::default() };
        if raw.trim().is_empty() {
            return;
        }
        let now = now_ms();
        let (text, secs) = store::parse_due(&raw, local_at(now).sec_of_day());
        self.store.todos.push(Todo { text, done: false, due: secs.map(|s| now + s * 1000), notified: false });
        self.store.save();
        self.schedule();
        self.retarget();
    }

    fn edit_key(&mut self, vk: VIRTUAL_KEY) -> bool {
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
        let e = &mut self.edit;
        match vk {
            VK_LEFT => {
                let to = match e.selection() {
                    Some((s, _)) if !shift => s,
                    _ => e.cursor.saturating_sub(1),
                };
                e.move_to(to, shift);
            }
            VK_RIGHT => {
                let to = match e.selection() {
                    Some((_, end)) if !shift => end,
                    _ => e.cursor + 1,
                };
                e.move_to(to, shift);
            }
            VK_HOME => e.move_to(0, shift),
            VK_END => e.move_to(e.text.len(), shift),
            VK_DELETE => e.delete(),
            VK_A if ctrl => e.select_all(),
            VK_Z if ctrl && shift => e.redo(),
            VK_Z if ctrl => e.undo(),
            VK_Y if ctrl => e.redo(),
            VK_C | VK_X if ctrl => {
                if let Some(s) = e.selected() {
                    let cut = vk == VK_X;
                    self.ignore_clip = sys::write_clipboard(self.hwnd, &s) && false; // a copy from Piko is still a copy
                    if cut {
                        self.edit.delete();
                    }
                }
            }
            VK_V if ctrl => {
                if let Some(s) = sys::read_clipboard(self.hwnd) {
                    self.edit.insert(&s);
                }
            }
            _ => return false,
        }
        self.dirty = true;
        true
    }

    fn edit_char(&mut self, ch: char) {
        let f = self.field;
        match ch {
            '\r' if f == Field::Wifi => {
                let pw: String = self.edit.text.iter().collect();
                if let Some(ssid) = self.wifi_pw.clone() {
                    self.wifi_note = Some(format!("Joining {ssid}…"));
                    crate::conn::join_wifi(ssid, Some(pw));
                }
                self.edit = Editor::default();
                self.field = Field::None;
                self.wifi_pw = None;
                self.pinned = false;
            }
            '\u{1b}' if f == Field::Wifi => {
                self.wifi_pw = None;
                self.edit = Editor::default();
                self.field = Field::None;
                self.pinned = false;
            }
            '\r' if f == Field::Ask => self.submit_ask(),
            '\u{1b}' if f == Field::Ask => {
                self.edit = Editor::default();
                self.collapse();
            }
            '\t' if f == Field::Ask => {
                self.ask.translate = !self.ask.translate;
                self.retarget();
            }
            '\r' if f == Field::Todo => self.commit_todo(),
            // Notes are multi-line: Enter is a new line, Esc leaves the note (it's saved).
            '\r' if f == Field::Note => self.edit.newline(),
            '\t' if f == Field::Note => self.edit.insert("    "),
            '\r' | '\t' if matches!(f, Field::ClipSearch | Field::AppSearch | Field::PkgSearch) => self.field_enter(ch == '\t'),
            '\u{1b}' => {
                // Esc leaves the field; a search box also clears.
                if matches!(f, Field::ClipSearch | Field::AppSearch | Field::PkgSearch) {
                    self.edit = Editor::default();
                }
                self.set_field(Field::None);
                unsafe {
                    let _ = SetFocus(None);
                }
            }
            '\u{8}' => self.edit.backspace(false),
            '\u{7f}' => self.edit.backspace(true), // Ctrl+Backspace: a whole word
            c if !c.is_control() && (self.edit.text.len() < self.edit.cap() || self.edit.selection().is_some()) => {
                self.edit.insert(&c.to_string());
            }
            _ => {}
        }
        self.field_changed();
        self.dirty = true;
    }

    /// The line being sung, when lyrics should show in the collapsed notch.
    pub fn compact_lyric(&self) -> Option<&str> {
        if !(self.store.settings.lyrics && self.store.settings.lyrics_compact && self.playing()) {
            return None;
        }
        let (l, m) = (self.lyrics.as_ref()?, self.media.as_ref()?);
        if l.key != m.key || l.lines.is_empty() {
            return None;
        }
        let i = l.active(m.position() + 250)?;
        Some(l.lines[i].1.as_str()).filter(|s| !s.is_empty()).or(Some("♪"))
    }

    /// Wake exactly when the next lyric line starts (no polling).
    fn schedule_lyric(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), T_LYRIC);
        }
        if !self.playing() || !self.store.settings.lyrics_compact {
            return;
        }
        let (Some(l), Some(m)) = (&self.lyrics, &self.media) else { return };
        let pos = m.position() + 250;
        if let Some((t, _)) = l.lines.iter().find(|(t, _)| *t > pos) {
            let ms = (t - pos).clamp(16, i32::MAX as i64) as u32;
            unsafe {
                SetTimer(Some(self.hwnd), T_LYRIC, ms, None);
            }
        }
    }

    fn maybe_fetch_lyrics(&mut self) {
        let want = self.store.settings.lyrics && (self.store.settings.lyrics_compact || (self.lyrics_on && self.expanded));
        if !want {
            return;
        }
        let Some(m) = &self.media else { return };
        if self.lyrics_key == m.key {
            return;
        }
        self.lyrics_key = m.key;
        self.lyrics = None;
        self.lscroll.snap(0.0);
        let browser = lyrics::from_browser(&m.app);
        lyrics::fetch(m.key, m.artist.clone(), m.title.clone(), m.dur_ms, browser);
    }

    /// Keep checking for in-place full-screen only while an app is in front on this monitor.
    fn watch_fullscreen(&mut self) {
        let want = self.store.settings.hide_fullscreen && sys::app_in_front_on(self.mon, self.hwnd);
        unsafe {
            if want {
                SetTimer(Some(self.hwnd), T_FS, 1000, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), T_FS);
            }
        }
    }

    fn check_fullscreen(&mut self) {
        let full = self.store.settings.hide_fullscreen && sys::fullscreen_on(self.mon, self.hwnd);
        // Turned off: hidden like over a full-screen app, unless a panel was opened from the bar.
        let fs = full || (!self.store.settings.notch && !self.summoned);
        if fs != self.hidden {
            self.hidden = fs;
            unsafe {
                let _ = ShowWindow(self.hwnd, if fs { SW_HIDE } else { SW_SHOWNOACTIVATE });
            }
            if fs {
                self.peek = None;
                self.collapse();
            } else {
                self.retarget();
                self.next_queued();
            }
            self.on_fullscreen(full);
            self.retarget();
        }
        // Not while a menu is open: the notch would jump above it (owned or another app's).
        if !fs && !crate::menu::is_open() && !crate::tray::menu_active() {
            // Re-assert topmost (another topmost window may have come above us). No-op moves
            // still make Windows synthesize mouse moves under the cursor, so skip when unneeded.
            unsafe {
                let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOSENDCHANGING);
            }
        }
    }

    // ---------------- menu ----------------

    /// The shelf file or clipboard item under a right-click, if any.
    pub fn rclick_target(&self, lp: LPARAM) -> Option<Target> {
        if !self.expanded || !matches!(self.page, Page::Shelf | Page::Clipboard) || self.show_qr {
            return None;
        }
        let x = (lp.0 & 0xffff) as i16 as f32 / self.scale;
        let y = ((lp.0 >> 16) & 0xffff) as i16 as f32 / self.scale;
        let (shelf, clip) = match self.hit(x, y) {
            Some(Act::ShelfItem(i)) | Some(Act::ShelfRemove(i)) if i < self.store.shelf.len() => (Some(i), None),
            Some(Act::Clip(i)) | Some(Act::ClipPin(i)) if i < self.clip_view().len() => (None, Some(i)),
            _ => return None,
        };
        if self.ls_on {
            crate::localsend::announce(); // freshen the phone list for next time
        }
        if self.kde_on {
            crate::kdeconnect::announce();
        }
        Some(Target {
            shelf,
            clip,
            image: shelf.is_some_and(|i| sys::is_image(&self.store.shelf[i])),
            sharing: self.ls_on || self.kde_on || self.qs_on,
            quick_share: self.qs_on,
            iphone: self.store.settings.smb_on && shelf.is_some(),
            phones: self.ls_devices.iter().map(|d| d.alias.clone()).collect(),
            androids: self.androids().iter().map(|p| p.name.clone()).collect(),
        })
    }

    /// Paired Android phones that are connected, in menu order.
    fn androids(&self) -> Vec<crate::kdeconnect::Phone> {
        self.kde_phones.iter().filter(|p| p.paired).cloned().collect()
    }

    /// A choice from the right-click menu (100+ = send to phone #n).
    pub fn item_cmd(&mut self, t: &Target, cmd: u32) {
        if cmd == 300 {
            let what = match (t.shelf.and_then(|i| self.store.shelf.get(i).cloned()), t.clip.and_then(|i| self.clip_text(i))) {
                (Some(p), _) => crate::quickshare::What::Files(vec![p.into()]),
                (None, Some(text)) => crate::quickshare::What::Text(text),
                _ => return,
            };
            self.open_send_to(what);
            return;
        }
        if cmd >= 200 {
            let Some(p) = self.androids().get((cmd - 200) as usize).cloned() else { return };
            if let Some(path) = t.shelf.and_then(|i| self.store.shelf.get(i).cloned()) {
                crate::kdeconnect::send_file(p.id, path);
            } else if let Some(text) = t.clip.and_then(|i| self.clip_text(i)) {
                crate::kdeconnect::send_text(&p.id, &text);
            }
            return;
        }
        let phone = if cmd >= 100 { self.ls_devices.get((cmd - 100) as usize).cloned() } else { None };
        if let Some(i) = t.shelf {
            match phone {
                Some(d) => {
                    if let Some(p) = self.store.shelf.get(i).cloned() {
                        crate::localsend::send(d, crate::localsend::Payload::Files(vec![p]));
                    }
                }
                None => self.shelf_cmd(i, cmd),
            }
        } else if let Some(text) = t.clip.and_then(|i| self.clip_text(i)) {
            match phone {
                Some(d) => crate::localsend::send(d, crate::localsend::Payload::Text(text)),
                None if cmd == 5 => self.ignore_clip = sys::write_clipboard(self.hwnd, &text),
                None => {}
            }
        }
    }

    /// Lines the incoming prompt lists: the text, up to 3 files, "and N more".
    pub fn incoming_lines(&self) -> usize {
        if let Some(q) = &self.qs_incoming {
            // texts (up to 1), files (up to 3, then "and N more"), and the code line
            let f = q.files.len();
            return ((!q.texts.is_empty()) as usize + f.min(3) + (f > 3) as usize).clamp(1, 4) + 1;
        }
        if self.ls_incoming.is_none() && self.kde_pair.is_some() {
            return 1;
        }
        self.ls_incoming.as_ref().map_or(1, |(_, _, _, f, t)| (t.is_some() as usize + f.len().min(3) + (f.len() > 3) as usize).clamp(1, 4))
    }

    /// Start or stop nearby sharing to match the setting.
    fn sync_nearby(&mut self) {
        let alias = format!("{} ({})", crate::APP_NAME, std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into()));
        let pairs: Vec<(String, String)> = self.store.settings.kde_paired.iter().map(|p| (p[0].clone(), p[2].clone())).collect();
        let want = self.store.settings.kde_enabled;
        if want && !self.kde_on {
            self.kde_on = crate::kdeconnect::start(&alias, pairs);
        } else if !want && self.kde_on {
            crate::kdeconnect::stop();
            self.kde_on = false;
            self.kde_phones.clear();
        } else if self.kde_on {
            crate::kdeconnect::set_paired(pairs);
        }
        let (want, visible, public) = (self.store.settings.qs_enabled, self.store.settings.qs_visible, self.store.settings.qs_public);
        if want && !self.qs_on {
            self.qs_on = crate::quickshare::start(&alias, visible, public);
            self.qs_vis = (visible, public);
        } else if !want && self.qs_on {
            crate::quickshare::stop();
            self.qs_on = false;
            self.qs_devices.clear();
        } else if self.qs_on && self.qs_vis != (visible, public) {
            self.qs_vis = (visible, public);
            std::thread::spawn(move || crate::quickshare::set_visible(visible, public)); // COM + mDNS: off the UI thread
        }
        let want = self.store.settings.ls_enabled;
        if want && !self.ls_on {
            self.ls_on = crate::localsend::start(&alias, self.store.settings.ls_trusted.clone());
        } else if !want && self.ls_on {
            crate::localsend::stop();
            self.ls_on = false;
            self.ls_devices.clear();
        } else if self.ls_on {
            crate::localsend::set_trusted(self.store.settings.ls_trusted.clone());
        }
    }

    /// The month the calendar shows: (year, month).
    pub fn cal_month(&self) -> (i64, i64) {
        let t = local_at(now_ms());
        let (y, m, _) = crate::store::add_months(t.year as i64, t.month as i64, 1, self.cal_offset);
        (y, m)
    }

    /// A soft cross-fade when the calendar flips month (the page content re-renders).
    fn roll_page(&mut self) {
        self.pfade.snap(0.35);
        self.pfade.to(1.0, anim::FADE);
        self.dirty = true;
    }

    /// Output volume 0..1 for the quick panel (one cheap COM call).
    pub fn volume_level(&self) -> f32 {
        self.audio.as_ref().map_or(0.0, |a| a.level().0)
    }

    /// The hidden tray icon under a right-click, and its bottom edge in client pixels.
    pub fn tray_at(&self, lp: LPARAM) -> Option<(String, String, POINT)> {
        if !self.expanded || self.page != Page::Panel {
            return None;
        }
        let x = (lp.0 & 0xffff) as i16 as f32 / self.scale;
        let y = ((lp.0 >> 16) & 0xffff) as i16 as f32 / self.scale;
        let act @ Act::Tray(i) = self.hit(x, y)? else { return None };
        let (name, exe, _) = self.tray.get(i as usize)?;
        let [left, ..] = self.hit_rect(act)?;
        // Just below the notch, never over it: the menu belongs to another app's window.
        let anchor = POINT { x: (left * self.scale).round() as i32, y: ((self.h.target + 6.0) * self.scale).round() as i32 };
        Some((name.clone(), exe.clone(), anchor))
    }

    /// Drag on a quick panel slider: brightness or volume follows the pointer.
    /// A quick setting's switch: 0 Wi-Fi, 1 Bluetooth, 2 microphone, 3 keep awake, 4 dark mode,
    /// 5 snip.
    pub fn quick_toggle(&mut self, n: u8) {
        match n {
            0 => {
                let on = !self.radios.wifi.unwrap_or(false);
                self.radios.wifi = Some(on); // answer instantly; the radio follows
                crate::quick::set_radio(false, on);
            }
            1 => {
                let on = !self.radios.bluetooth.unwrap_or(false);
                self.radios.bluetooth = Some(on);
                crate::quick::set_radio(true, on);
            }
            2 => {
                let m = !self.mic_muted.unwrap_or(false);
                crate::quick::set_mic_muted(m);
                self.mic_muted = crate::quick::mic_muted();
            }
            3 => {
                self.awake = !self.awake;
                crate::quick::set_keep_awake(self.awake);
            }
            4 => {
                // Under a cross-fade; Piko's own look follows Windows' notice (WM_SETTINGCHANGE).
                let fade = if self.anim_ok { crate::quick::freeze_screen() } else { None };
                crate::quick::set_dark_mode(!crate::quick::dark_mode());
                drop(fade);
            }
            5 => {
                self.collapse();
                crate::quick::snip();
            }
            6 => {
                self.power_saver = !crate::quick::power_saver();
                crate::quick::set_power_saver(self.power_saver);
            }
            _ => {}
        }
        self.dirty = true;
    }

    pub fn quick_slide(&mut self, k: u8, x: f32) {
        let Some(r) = self.hit_rect(Act::QSlider(k)) else { return };
        let f = ((x - r[0]) / r[2]).clamp(0.0, 1.0);
        if k == 0 {
            // Only write the power scheme when the whole percent changes.
            if (f * 100.0).round() as i32 != (self.brightness * 100.0).round() as i32 {
                self.brightness = f;
                crate::quick::set_brightness_soon((f * 100.0).round() as u32);
            }
        } else if let Some(au) = &self.audio {
            au.set(f);
        }
        self.dirty = true;
    }

    /// The QR that pairs Piko Companion, turning the Android link on if needed (None until it
    /// listens, or with no network).
    pub fn pair_code(&mut self) -> Option<(usize, Vec<bool>)> {
        if !self.store.settings.kde_enabled {
            self.store.settings.kde_enabled = true;
            self.store.save();
            self.sync_nearby();
        }
        crate::kdeconnect::pair_link().as_deref().and_then(qr_modules)
    }

    /// Show the QR that pairs Piko Companion in the notch.
    pub fn open_pair(&mut self) {
        self.pair_qr = self.pair_code();
        self.summon();
        self.pinned = true;
        if !self.expanded {
            self.expand();
        }
        self.prev_page = None;
        self.page = Page::Pair;
        self.pfade.snap(1.0);
        self.retarget();
    }

    /// A transfer ended: log it (Share → Transfers) and let the live activity shrink or end.
    fn xfer_ended(&mut self, peer: String, out: bool, error: Option<&str>) {
        self.xfer_log.insert(0, XferLog { peer, out, ok: error.is_none(), detail: error.unwrap_or(if out { "Sent" } else { "Received" }).to_string(), at: now_ms() });
        self.xfer_log.truncate(20);
        self.retarget();
        self.update_tick();
    }

    /// Progress arrived: the transfer's live activity glides to it (the UI interpolates between
    /// the ~10 Hz updates). Shown as long as a transfer runs, alongside music, timers, anything.
    fn show_transfer(&mut self) {
        let Some(x) = self.xfers.iter().max_by_key(|x| x.total) else { return };
        let frac = if x.total > 0 { x.done as f32 / x.total as f32 } else { 0.0 };
        if self.live_changed() {
            self.level.snap(frac);
        }
        self.level.to(frac, anim::LEVEL);
        self.retarget();
        self.update_tick();
    }

    /// Speed and time left of the transfer the peek shows: ("12.4 MB/s", "8 s left").
    pub fn transfer_rate(&self) -> (String, String) {
        let Some(x) = self.xfers.iter().max_by_key(|x| x.total) else { return (String::new(), String::new()) };
        let secs = x.start.elapsed().as_secs_f64();
        if secs < 0.5 || x.done == 0 {
            return (String::new(), String::new());
        }
        let bps = x.done as f64 / secs;
        let left = (x.total.saturating_sub(x.done) as f64 / bps).ceil() as u64;
        let left = if left >= 60 { format!("{}:{:02} left", left / 60, left % 60) } else { format!("{left} s left") };
        (format!("{:.1} MB/s", bps / 1e6), left)
    }

    /// Files from Explorer's Send to: the Quick Share picker (or why it can't open).
    pub fn send_files(&mut self, files: Vec<String>) {
        if files.is_empty() {
            return;
        }
        if !self.qs_on {
            self.peek(PeekKind::Phone("Turn on Quick Share".into(), "Settings → Phone".into()), 3200);
            return;
        }
        self.open_send_to(crate::quickshare::What::Files(files.into_iter().map(Into::into).collect()));
    }

    /// Settings → Phone → iPhone folder: set up (one administrator prompt) with a fresh password.
    pub fn smb_setup(&mut self) {
        let pw = crate::smb::new_password();
        self.store.settings.smb_password = sys::protect(&pw);
        self.store.save();
        crate::smb::setup(pw);
    }

    /// The iPhone folder's password, for the Settings row and its Copy button.
    pub fn smb_password(&self) -> Option<String> {
        sys::unprotect(&self.store.settings.smb_password)
    }

    pub fn copy_smb_password(&mut self) {
        if let Some(pw) = self.smb_password() {
            self.ignore_clip = sys::write_clipboard(self.hwnd, &pw);
            self.peek(PeekKind::Phone("Password copied".into(), "Paste it in Files".into()), 2000);
        }
    }

    /// Settings → Phone → iPhone Shortcuts: the address and key, ready to paste into a Shortcut.
    pub fn copy_shortcut_setup(&mut self) {
        let Some(url) = &self.share_url else { return };
        let (base, key) = url.split_once("/#").unwrap_or((url.as_str(), ""));
        let text = format!("Address: {base}\r\nX-Key: {key}");
        self.ignore_clip = sys::write_clipboard(self.hwnd, &text);
        self.peek(PeekKind::Phone("Copied for Shortcuts".into(), "Address and key".into()), 2200);
    }

    /// The Quick Share picker: look for phones (BLE beacon + mDNS) while it's open.
    pub fn open_send_to(&mut self, what: crate::quickshare::What) {
        self.summon();
        if !self.qs_on {
            return;
        }
        self.qs_devices.clear();
        self.qs_pick = Some(what);
        crate::quickshare::browse(true);
        self.pinned = true;
        if !self.expanded {
            self.expand();
        }
        self.prev_page = None;
        self.page = Page::SendTo;
        self.pfade.snap(1.0);
        self.retarget();
    }

    /// Something to ask about in the notch (a phone's send or pair request): open the prompt, pinned.
    fn open_prompt(&mut self) {
        self.summon();
        self.pinned = true;
        if !self.expanded {
            self.expand();
        }
        self.prev_page = None;
        self.page = Page::Incoming;
        self.pfade.snap(1.0);
        unsafe {
            SetTimer(Some(self.hwnd), T_LS, 59_000, None);
        }
        self.retarget();
    }

    /// Text from a phone: onto the clipboard (and history), with a peek.
    fn phone_text(&mut self, text: String, label: String, ms: u32) {
        self.ignore_clip = sys::write_clipboard(self.hwnd, &text);
        if self.store.settings.clipboard_history {
            self.clips.retain(|c| *c != text);
            self.clips.insert(0, text.clone());
            self.clips.truncate(CLIP_MAX);
        }
        let one: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(48).collect();
        self.peek(PeekKind::Phone(one, label), ms);
    }

    /// A file from a phone: onto the shelf, with a peek.
    fn phone_file(&mut self, path: String, from: &str) {
        self.store.shelf.retain(|x| *x != path);
        sys::spawn_thumb(path_key(&path), path.clone());
        self.store.shelf.insert(0, path.clone());
        self.store.shelf.truncate(store::SHELF_MAX);
        self.store.save();
        let name = std::path::Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.peek(PeekKind::Phone(name, format!("From {from}")), 2800);
    }

    fn ls_decide(&mut self, d: u8) {
        if let Some((id, _, fp, _, _)) = self.ls_incoming.take() {
            if d == 2 && !self.store.settings.ls_trusted.contains(&fp) {
                self.store.settings.ls_trusted.push(fp);
                self.store.save();
                crate::localsend::set_trusted(self.store.settings.ls_trusted.clone());
            }
            crate::localsend::decide(id, d > 0, d == 2);
        }
        unsafe {
            let _ = KillTimer(Some(self.hwnd), T_LS);
        }
        self.collapse();
    }

    /// Shelf menu: 1 PNG, 2 JPEG (converted off the UI thread), 3 show in folder, 4 remove.
    pub fn shelf_cmd(&mut self, i: usize, cmd: u32) {
        let Some(p) = self.store.shelf.get(i).cloned() else { return };
        match cmd {
            1 | 2 => {
                std::thread::spawn(move || {
                    sys::com_mta();
                    sys::post(sys::WM_APP_CONVERTED, sys::convert_image(&p, cmd == 1));
                });
            }
            3 => sys::reveal(&p),
            6 => match crate::smb::to_outbox(&p) {
                Ok(d) => self.peek(PeekKind::Phone(d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), "In the iPhone folder".into()), 2400),
                Err(e) => self.peek(PeekKind::Phone(format!("Couldn't: {e}"), String::new()), 3200),
            },
            4 => {
                self.store.shelf.remove(i);
                self.thumbs.remove(&path_key(&p));
                self.store.save();
                self.share_sync();
            }
            _ => {}
        }
        self.dirty = true;
    }

    pub fn menu_state(&self) -> [bool; 10] {
        let s = &self.store.settings;
        [s.lyrics, s.clipboard_history, s.peeks, sys::autostart(), s.glass, s.live_waveform, s.companion, s.minimal, s.notch, self.store.menubar.on]
    }

    /// Shows or hides the notch (Settings, the tray icon's menu, the menu bar's menu).
    pub fn set_notch(&mut self, on: bool) {
        self.store.settings.notch = on;
        self.store.save();
        self.apply_settings();
    }

    /// Something the user asked to see (a panel, the pairing QR, a phone's request) shows even with
    /// the notch turned off: it drops down for it, then goes again once closed. False while a
    /// full-screen app has the screen.
    fn summon(&mut self) -> bool {
        if self.hidden && !self.store.settings.notch && !self.summoned {
            self.summoned = true;
            self.check_fullscreen();
        }
        !self.hidden
    }

    /// Opens one of the notch's panels from the menu bar: 0 Control Center, 1 its Wi-Fi list,
    /// 2 the app launcher with its search field ready, 3 the calendar, 4 notifications. Again on the same panel
    /// closes it. Works with the notch turned off too (shown for the panel only). `false` while a
    /// full-screen app hides it (the caller uses Windows' own).
    pub fn open_from_bar(&mut self, what: u8) -> bool {
        if !self.summon() {
            return false; // a full-screen app has the screen
        }
        let page = match what {
            0 | 1 => Page::Panel,
            2 => Page::Launcher,
            4 => Page::Notifications,
            _ => Page::Calendar,
        };
        let view = if what == 1 { 1 } else { 0 };
        if self.expanded && self.page == page && (page != Page::Panel || self.panel_view == view) {
            self.collapse();
            return true;
        }
        self.pinned = true;
        if self.expanded {
            self.set_page(page);
        } else {
            self.expand_to = Some(page);
            self.expand();
        }
        if page == Page::Panel && self.panel_view != view {
            self.activate(Act::PanelView(view), 0.0);
        }
        if page == Page::Launcher {
            self.set_field(Field::AppSearch);
        }
        unsafe {
            let _ = SetForegroundWindow(self.hwnd);
        }
        self.dirty = true;
        true
    }

    /// Mutes or unmutes the speakers.
    pub fn toggle_mute(&mut self) {
        if let Some(au) = &self.audio {
            au.set_mute(!self.muted);
        }
    }

    pub fn menu(&mut self, cmd: u32) {
        let s = &mut self.store.settings;
        match cmd {
            1 => s.lyrics = !s.lyrics,
            2 => {
                s.clipboard_history = !s.clipboard_history;
                if !s.clipboard_history {
                    self.clips.clear();
                }
                self.share_sync();
            }
            3 => s.peeks = !s.peeks,
            4 => sys::set_autostart(!sys::autostart()),
            6 => s.glass = !s.glass,
            7 => s.live_waveform = !s.live_waveform,
            12 => s.companion = !s.companion,
            13 => s.minimal = !s.minimal,
            14 => s.notch = !s.notch,
            15 => self.store.menubar.on = !self.store.menubar.on,
            5 => {
                if let Some(dir) = crate::store::data_dir() {
                    let _ = std::fs::create_dir_all(&dir);
                    sys::open_path(&dir.to_string_lossy());
                }
            }
            9 => unsafe {
                let _ = DestroyWindow(self.hwnd);
            },
            _ => return,
        }
        self.store.save();
        if matches!(cmd, 14 | 15) {
            self.apply_settings();
        }
        self.update_tick();
        self.dirty = true;
    }

    /// Start or stop phone sharing; keeps the QR code and the served snapshot in step.
    pub fn set_share(&mut self, on: bool) {
        self.share_url = None;
        self.share_qr = None;
        self.store.settings.share = on;
        if !on {
            crate::share::stop();
        } else {
            if self.store.settings.share_key.len() != 32 {
                self.store.settings.share_key = crate::share::new_key();
            }
            self.share_url = crate::share::start(&self.store.settings.share_key);            self.share_qr = self.share_url.as_deref().and_then(qr_modules);
            self.share_sync();
        }
        self.store.save();
        self.dirty = true;
    }

    /// One swipe step: next/previous page while open, next/previous track while closed.
    fn swipe(&mut self, dir: i32) {
        if self.expanded && self.page != Page::Ask {
            let pages = self.pages();
            if let Some(i) = pages.iter().position(|p| *p == self.page) {
                let j = (i as i32 + dir).clamp(0, pages.len() as i32 - 1) as usize;
                if j != i {
                    self.set_page(pages[j]);
                    self.retarget();
                } else {
                    self.wobble.kick(dir as f32 * 120.0, anim::WOBBLE); // end of the row: a small bump
                }
            }
        } else if !self.expanded && self.media.is_some() {
            media::command(if dir > 0 { media::Cmd::Next } else { media::Cmd::Prev });
            self.wobble.kick(dir as f32 * 160.0, anim::WOBBLE);
        }
        self.dirty = true;
    }

    /// Ctrl+Alt+Space: open the Ask bar with the cursor in it (again closes it).
    pub fn open_ask(&mut self) {
        self.summon();
        if self.expanded && self.page == Page::Ask {
            self.collapse();
            return;
        }
        self.pinned = true;
        if !self.expanded {
            self.expand();
        }
        self.prev_page = None;
        self.page = Page::Ask;
        self.pfade.snap(1.0);
        self.field = Field::Ask;
        self.edit = Editor { focused: true, ..Default::default() };
        self.ask.action = 0;
        self.ask.provider = self.store.settings.ask_provider;
        let k = &mut self.ask;
        (k.answer, k.busy, k.err, k.math, k.shown, k.scroll) = (String::new(), false, false, false, 0.0, 0.0);
        unsafe {
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(Some(self.hwnd));
        }
        self.retarget();
    }

    /// (encrypted key, model) for one AI.
    pub fn provider_cfg(&self, p: crate::ask::Provider) -> (&str, &str) {
        let st = &self.store.settings;
        match p {
            crate::ask::Provider::Gemini => (&st.ai_key, &st.ai_model),
            crate::ask::Provider::OpenAi => (&st.openai_key, &st.openai_model),
            crate::ask::Provider::Claude => (&st.claude_key, &st.claude_model),
        }
    }

    pub fn providers_with_keys(&self) -> Vec<crate::ask::Provider> {
        crate::ask::PROVIDERS.into_iter().filter(|p| !self.provider_cfg(*p).0.is_empty()).collect()
    }

    /// Enter in the Ask bar: math and currency locally, everything else to the chosen AI.
    fn submit_ask(&mut self) {
        let q: String = self.edit.text.iter().collect::<String>().trim().to_string();
        if q.is_empty() {
            return;
        }
        self.ask.action = 0;
        self.ask_query(q, None);
    }

    /// Ask the chosen AI (or the calculator). `shown` replaces the question in the transcript
    /// (AI actions send a long prompt but show "Summarize · …").
    fn ask_query(&mut self, q: String, shown: Option<String>) {
        // The chosen AI if it has a key, else the first one that does.
        let chosen = crate::ask::Provider::from_index(self.ask.provider);
        let provider = if self.provider_cfg(chosen).0.is_empty() { self.providers_with_keys().first().copied().unwrap_or(chosen) } else { chosen };
        self.ask.provider = provider.index();
        let (enc, model) = self.provider_cfg(provider);
        let key = sys::unprotect(enc);
        let model = if model.trim().is_empty() { provider.default_model().to_string() } else { model.trim().to_string() };
        let st = &self.store.settings;
        let target = if st.translate_to.trim().is_empty() { format!("the language of the locale {}", sys::user_language()) } else { st.translate_to.trim().to_string() };
        let k = &mut self.ask;
        k.gen += 1;
        (k.query, k.answer, k.busy, k.err, k.math, k.shown, k.scroll) = (shown.clone().unwrap_or_else(|| q.clone()), String::new(), false, false, false, 0.0, 0.0);
        let body = q.trim_end_matches('=').trim();
        let mathy = shown.is_none() && !k.translate && (q.ends_with('=') || crate::calc::looks_like_math(&q));
        if mathy {
            if let Some((amt, from, to)) = crate::calc::currency(body) {
                k.busy = true;
                crate::ask::currency(k.gen, amt, from, to);
            } else if let Ok(v) = crate::calc::eval(body) {
                (k.answer, k.math, k.shown) = (format!("= {}", crate::calc::fmt(v)), true, 1e9);
            } else {
                (k.answer, k.err, k.shown) = ("That isn't a sum I can work out.".into(), true, 1e9);
            }
        } else if let Some(key) = key {
            k.busy = true;
            crate::ask::ask(k.gen, provider, key, model, q, k.translate.then_some(target));
        } else {
            k.answer = "Add a Gemini, ChatGPT or Claude key in Settings → Ask to ask anything or translate.\nMath and currency work without one: end with =, like 12*4= or 100usd to idr=".into();
            (k.err, k.shown) = (true, 1e9);
        }
        self.retarget();
        self.dirty = true;
    }

    /// Reveal streamed text at a reading-friendly pace that catches up when far behind.
    fn type_out(&mut self, dt: f32) {
        if self.page != Page::Ask {
            return;
        }
        let total = self.ask.answer.chars().count() as f32;
        if self.ask.shown < total {
            let behind = total - self.ask.shown;
            self.ask.shown = (self.ask.shown + dt * (120.0 + behind * 6.0)).min(total);
            let (_, th, _) = self.target();
            if (th - self.h.target).abs() > 0.5 {
                self.h.to(th, anim::EXPAND);
            }
            self.dirty = true;
        }
    }

    pub fn reload_calendar(&mut self) {
        self.refresh_calendar(true);
    }

    /// Events to list in To-do: still running or starting before the end of tomorrow.
    pub fn upcoming_events(&self, now: i64) -> Vec<&crate::calendar::Event> {
        let horizon = crate::store::local_midnight(now) + 2 * 86_400_000;
        self.events.iter().filter(|e| e.end > now && e.start < horizon).collect()
    }

    /// Reload the calendar link: on start, when the link changes, and every 15 minutes.
    fn refresh_calendar(&mut self, force: bool) {
        let enc = self.store.settings.ics_url.clone();
        if enc.is_empty() {
            self.events.clear();
            self.cal_status.clear();
            self.cal_url_seen.clear();
            unsafe {
                let _ = KillTimer(Some(self.hwnd), T_CAL);
            }
            return;
        }
        if !force && enc == self.cal_url_seen {
            return;
        }
        self.cal_url_seen = enc.clone();
        if let Some(url) = sys::unprotect(&enc) {
            self.cal_status = "Loading…".into();
            crate::calendar::fetch(url);
        }
        unsafe {
            SetTimer(Some(self.hwnd), T_CAL, 15 * 60 * 1000, None);
        }
    }

    /// New pairing key: every phone paired so far is locked out.
    pub fn reset_pairing(&mut self) {
        self.store.settings.share_key = crate::share::new_key();
        let on = self.store.settings.share;
        self.set_share(on);
    }

    fn share_sync(&self) {
        if self.share_url.is_some() {
            let clips: &[String] = if self.store.settings.clipboard_history { &self.clips } else { &[] };
            crate::share::publish(&self.store.shelf, clips);
        }
    }

    /// Re-derive everything that depends on settings (called by the settings window).
    pub fn apply_settings(&mut self) {
        crate::dock::theme::forget();
        if crate::dock::theme::current(&self.store.dock.theme).wallpaper {
            crate::dock::theme::refresh_wallpaper(); // the menu bar and menus are tinted with it too
        }
        sys::set_hotkey(self.hwnd, self.store.settings.hotkey);
        sys::set_ocr_hotkey(self.hwnd, self.store.settings.ocr);
        sys::set_ask_hotkey(self.hwnd, self.store.settings.ask_hotkey);
        if !self.store.settings.hide_native_osd {
            sys::set_native_osd_hidden(false);
        }
        if !self.store.settings.clipboard_history {
            self.clips.clear();
        }
        if self.store.settings.share != self.share_url.is_some() {
            self.set_share(self.store.settings.share);
        }
        self.share_sync();
        self.refresh_calendar(false);
        self.sync_nearby();
        sys::set_tray_icon(self.hwnd, self.store.settings.tray_icon);
        self.apply_motion();
        self.sync_sampler();
        self.place();
        self.check_fullscreen();
        crate::dock::sync(self);
        crate::corners::configure(&self.store.corners);
        crate::menubar::sync(self);
        self.maybe_fetch_lyrics();
        self.schedule_lyric();
        self.schedule();
        self.retarget();
        self.update_tick();
        self.store.save();
    }

    // ---------------- message handling ----------------

    pub fn handle(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let x = (lp.0 & 0xffff) as i16 as f32 / self.scale;
        let y = ((lp.0 >> 16) & 0xffff) as i16 as f32 / self.scale;
        match msg {
            WM_MOUSEMOVE => self.on_move(x, y),
            WM_MOUSELEAVE => {
                self.tracking = false;
                if std::mem::replace(&mut self.inside, false) && !self.expanded {
                    self.retarget();
                }
                self.hot = None;
                self.dirty = true;
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), T_HOVER);
                    SetTimer(Some(self.hwnd), T_LEAVE, self.store.settings.close_delay_ms, None);
                }
            }
            WM_LBUTTONDOWN => {
                if !self.expanded {
                    // A chip opens its own activity's page.
                    if let Some(p) = self.chip_at(x).and_then(|i| self.bubble_live[i]).map(|l| l.page().unwrap_or(self.run_page())) {
                        self.peek = None;
                        self.page = p;
                        self.expand_to = Some(p);
                    }
                    self.expand();
                    return Some(LRESULT(0));
                }
                let hit = self.hit(x, y);
                // Clicking anywhere but a field leaves it (its draft stays).
                let keeps = matches!(hit, Some(Act::TodoInput | Act::AskInput | Act::AskProvider | Act::ClipSearchFocus | Act::LauncherSearch | Act::NoteEdit | Act::PkgSearch | Act::ClipFilter(_)));
                if self.edit.focused && self.wifi_pw.is_none() && !keeps {
                    if matches!(self.field, Field::Ask | Field::Todo) {
                        self.edit.focused = false;
                    } else {
                        self.set_field(Field::None);
                    }
                }
                if let Some(a) = hit {
                    self.press = Some((a, x, y));
                    if a == Act::Seek {
                        self.scrub = Some(x);
                    }
                    if let Act::QSlider(k) = a {
                        self.quick_slide(k, x);
                    }
                    if let Act::MixVol(i) = a {
                        self.mix_slide(i, x, false);
                    }
                    unsafe {
                        SetCapture(self.hwnd);
                    }
                }
                self.dirty = true;
            }
            // Capture taken mid-press (Alt+Tab, a dialog, the lock screen): the button-up never
            // comes, so drop the press and scrub instead of dragging with a released mouse.
            WM_CAPTURECHANGED | WM_CANCELMODE if self.press.is_some() || self.scrub.is_some() => {
                self.press = None;
                self.scrub = None;
                self.dirty = true;
            }
            WM_LBUTTONUP => {
                unsafe {
                    let _ = ReleaseCapture();
                }
                if let Some((a, _, _)) = self.press.take() {
                    if let Act::MixVol(i) = a {
                        self.mix_slide(i, x, true); // the final value always lands
                    } else if a == Act::Seek || self.hit(x, y) == Some(a) {
                        self.activate(a, x);
                    }
                }
                self.scrub = None;
                self.dirty = true;
                if !self.inside {
                    unsafe {
                        SetTimer(Some(self.hwnd), T_LEAVE, self.store.settings.close_delay_ms, None);
                    }
                }
            }
            // Sideways two-finger swipe (or tilt wheel): pages when open, tracks when closed.
            0x020E => {
                let d = (wp.0 >> 16) as i16 as i32;
                // Over a shelf strip, a sideways swipe scrolls the strip instead of changing page.
                if self.expanded && self.strip_scroll(d as f32 * 0.9) {
                    return Some(LRESULT(0));
                }
                self.swipe_acc += d;
                if self.swipe_at.elapsed().as_millis() > 450 && self.swipe_acc.abs() >= 120 {
                    let dir = self.swipe_acc.signum();
                    self.swipe_acc = 0;
                    self.swipe_at = Instant::now();
                    self.swipe(dir);
                } else if self.swipe_at.elapsed().as_millis() <= 450 {
                    self.swipe_acc = 0; // one swipe = one step, however long the fling
                }
            }
            WM_MOUSEWHEEL => {
                let d = (wp.0 >> 16) as i16 as f32 / 120.0;
                if self.expanded && (self.strip_scroll(-d * 96.0) || self.list_scroll(-d * 52.0)) {
                    // a shelf strip or a page's list took it
                } else if self.expanded && self.page == Page::Panel && self.panel_view > 0 {
                    self.panel_scroll = (self.panel_scroll - d * 44.0).max(0.0);
                    self.dirty = true;
                } else if self.expanded && self.page == Page::Ask {
                    self.ask.scroll = (self.ask.scroll - d * 40.0).max(0.0);
                    self.dirty = true;
                } else if self.expanded && self.page == Page::Todo {
                    let max = self.store.todos.len().saturating_sub(crate::ui::TODO_ROWS);
                    self.todo_scroll = (self.todo_scroll as i32 - d.signum() as i32).clamp(0, max as i32) as usize;
                    self.dirty = true;
                } else if !self.expanded {
                    if let Some(a) = &self.audio {
                        let (v, _) = a.level();
                        a.set(((v + d * 0.02) * 50.0).round() / 50.0);
                    }
                }
            }
            WM_TIMER => self.on_timer(wp.0),
            WM_HOTKEY if wp.0 as i32 == sys::OCR_HOTKEY_ID => crate::ocr::start(),
            WM_HOTKEY if wp.0 as i32 == sys::ASK_HOTKEY_ID => self.open_ask(),
            WM_APP_ASK => {
                let r = *unsafe { take::<crate::ask::Reply>(lp) };
                if r.gen == self.ask.gen {
                    if r.append {
                        self.ask.answer.push_str(&r.text);
                    } else {
                        self.ask.answer = r.text;
                        self.ask.shown = 1e9; // a whole reply (currency, error) appears at once
                    }
                    self.ask.busy = !r.done;
                    self.ask.err = r.err;
                    if r.err {
                        self.ask.shown = 1e9;
                    }
                    self.retarget();
                }
                self.dirty = true;
            }
            WM_APP_CAL => {
                match *unsafe { take::<Option<Vec<crate::calendar::Event>>>(lp) } {
                    Some(v) => {
                        self.cal_status = format!("{} event{} in the coming week", v.len(), if v.len() == 1 { "" } else { "s" });
                        self.events = v;
                    }
                    None => self.cal_status = "Couldn't load the calendar. Check the link and your connection.".into(),
                }
                self.schedule();
                self.dirty = true;
                if let Some(s) = &mut self.settings_win {
                    s.dirty = true;
                }
            }
            WM_APP_UPDATE => {
                if let Some(s) = &mut self.settings_win {
                    s.dirty = true;
                }
            }
            WM_APP_KEYCHECK => {
                self.ask.key_check = *unsafe { take::<String>(lp) };
                if let Some(s) = &mut self.settings_win {
                    s.dirty = true;
                }
            }
            WM_APP_CONVERTED => {
                match *unsafe { take::<Option<String>>(lp) } {
                    Some(p) => {
                        sys::spawn_thumb(path_key(&p), p.clone());
                        self.store.shelf.retain(|x| *x != p);
                        self.store.shelf.insert(0, p.clone());
                        self.store.shelf.truncate(store::SHELF_MAX);
                        self.store.save();
                        self.share_sync();
                        let name = std::path::Path::new(&p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        self.peek(PeekKind::Converted(name, true), 2600);
                    }
                    None => self.peek(PeekKind::Converted("Couldn't convert that file".into(), false), 2600),
                }
                self.dirty = true;
            }
            WM_APP_LS => {
                use crate::localsend::Event;
                match *unsafe { take::<Event>(lp) } {
                    Event::Devices(list) => {
                        self.ls_devices = list;
                        if let Some(s) = &mut self.settings_win {
                            s.dirty = true;
                        }
                    }
                    Event::Incoming { id, alias, fingerprint, files, text } => {
                        if let Some((old, ..)) = self.ls_incoming.take() {
                            crate::localsend::decide(old, false, false); // one prompt at a time
                        }
                        self.ls_incoming = Some((id, alias, fingerprint, files, text));
                        self.open_prompt();
                    }
                    Event::Text { alias, text } => self.phone_text(text, format!("Copied · from {alias}"), 2800),
                    Event::Received { alias, path } => self.phone_file(path, &alias),
                    Event::Sending { to, sent, total } => {
                        // LocalSend sends one transfer at a time: one fixed id in the shared live activity.
                        match self.xfers.iter_mut().find(|x| x.id == LS_XFER) {
                            Some(x) => (x.done, x.total) = (sent, total),
                            None => self.xfers.push(Xfer { id: LS_XFER, peer: to, out: true, done: sent, total, start: Instant::now() }),
                        }
                        self.show_transfer();
                    }
                    Event::Sent { to, error } => {
                        self.xfers.retain(|x| x.id != LS_XFER);
                        self.xfer_ended(to.clone(), true, error.as_deref());
                        match error {
                            None => self.peek(PeekKind::Phone(format!("Sent to {to}"), "Done ✓".into()), 2200),
                            Some(e) => self.peek(PeekKind::Phone(e, String::new()), 3600),
                        }
                    }
                }
                self.share_sync();
                self.dirty = true;
            }
            WM_APP_QS => {
                use crate::quickshare::Event;
                match *unsafe { take::<Event>(lp) } {
                    Event::Devices(list) => {
                        self.qs_devices = list;
                        if self.page == Page::SendTo {
                            self.retarget(); // the picker grows a row per phone
                        }
                    }
                    Event::Incoming { id, from, pin, files, texts } => {
                        if self.qs_incoming.is_some() || self.ls_incoming.is_some() || self.kde_pair.is_some() {
                            crate::quickshare::decide(id, false); // one prompt at a time: never swap a code under the user
                        } else {
                            self.qs_incoming = Some(QsAsk { id, from, pin, files, texts });
                            self.open_prompt();
                        }
                    }
                    Event::Pin { to, pin } => self.peek(PeekKind::Code(format!("Accept on {to}"), format!("Code {pin}")), 8000),
                    Event::Progress { id, peer, out, done, total } => {
                        match self.xfers.iter_mut().find(|x| x.id == id) {
                            Some(x) => (x.done, x.total) = (done, total),
                            None => {
                                self.xfers.push(Xfer { id, peer, out, done, total, start: Instant::now() });
                                self.retarget();
                            }
                        }
                        self.show_transfer();
                    }
                    Event::Received { from, path } => self.phone_file(path, &from),
                    Event::Text { from, text } => self.phone_text(text, format!("Copied · from {from}"), 2800),
                    Event::Done { id, peer, out, error } => {
                        let was = self.xfers.iter().any(|x| x.id == id);
                        self.xfers.retain(|x| x.id != id);
                        if was {
                            self.xfer_ended(peer.clone(), out, error.as_deref());
                        }
                        if self.qs_incoming.as_ref().is_some_and(|q| q.id == id) {
                            // the phone gave up while we were asking
                            self.qs_incoming = None;
                            unsafe {
                                let _ = KillTimer(Some(self.hwnd), T_LS);
                            }
                            if self.page == Page::Incoming {
                                self.collapse();
                            }
                        }
                        match error {
                            None if out => self.peek(PeekKind::Phone(format!("Sent to {peer}"), "Done ✓".into()), 2200),
                            None => {} // received files already peeked one by one
                            Some(e) => self.peek(PeekKind::Phone(e, String::new()), 3600),
                        }
                    }
                }
                self.share_sync();
                self.dirty = true;
            }
            WM_COPYDATA => {
                let cds = unsafe { &*(lp.0 as *const windows::Win32::System::DataExchange::COPYDATASTRUCT) };
                if cds.dwData != COPYDATA_SEND || cds.lpData.is_null() {
                    return None;
                }
                let wide = unsafe { std::slice::from_raw_parts(cds.lpData as *const u16, cds.cbData as usize / 2) };
                let files: Vec<String> = String::from_utf16_lossy(wide).split('\n').filter(|p| std::path::Path::new(p).exists()).map(str::to_string).collect();
                self.send_files(files);
                return Some(LRESULT(1));
            }
            WM_APP_SMB => {
                match *unsafe { take::<Result<bool, String>>(lp) } {
                    Ok(on) => {
                        self.store.settings.smb_on = on;
                        if on {
                            crate::smb::watch_inbox();
                        } else {
                            self.store.settings.smb_password.clear();
                        }
                        self.store.save();
                        let what = if on { ("iPhone folder ready", "Connect from Files") } else { ("iPhone folder removed", "") };
                        self.peek(PeekKind::Phone(what.0.into(), what.1.into()), 2600);
                    }
                    Err(e) => self.peek(PeekKind::Phone(e, String::new()), 4000),
                }
                if let Some(s) = &mut self.settings_win {
                    s.dirty = true;
                }
            }
            WM_APP_SMBFILE => {
                let path = *unsafe { take::<String>(lp) };
                crate::share::mark_downloaded(std::path::Path::new(&path));
                self.phone_file(path, "iPhone");
                self.share_sync();
                self.dirty = true;
            }
            WM_APP_TRAY => {
                let icons = *unsafe { take::<Vec<crate::tray::TrayIcon>>(lp) };
                self.tray = icons.into_iter().map(|t| (t.name, t.exe, t.img.map(|(w, h, px)| Image::new(w, h, px)))).collect();
                self.retarget(); // the panel grows a row when there are icons
                self.dirty = true;
            }
            // wp 1: the click opened the app's window, so the notch makes way.
            WM_APP_TRAY_MENU_END if wp.0 == 1 => self.collapse(),
            WM_APP_TRAY_MENU_END => self.maybe_collapse(),
            WM_APP_CONN => {
                use crate::conn::ConnEvent;
                match *unsafe { take::<ConnEvent>(lp) } {
                    ConnEvent::Wifi(r) => {
                        self.wifi_busy = false;
                        self.update_tick();
                        self.wifi = Some(r);
                    }
                    ConnEvent::WifiJoined { ssid, result } => match result {
                        Ok(()) => {
                            self.wifi_note = Some(format!("Connected to {ssid}"));
                            self.wifi_pw = None;
                            self.edit = Editor::default();
                        }
                        // The menu bar's Wi-Fi panel is open: it asks.
                        Err(e) if e == "password" && crate::mbpanel::ask_password(&ssid) => self.wifi_note = None,
                        Err(e) if e == "password" => {
                            // Ask for it right here, in the panel.
                            self.wifi_note = None;
                            self.wifi_pw = Some(ssid);
                            self.field = Field::Wifi;
                            self.edit = Editor { focused: true, ..Default::default() };
                            unsafe {
                                let _ = SetForegroundWindow(self.hwnd);
                                let _ = SetFocus(Some(self.hwnd));
                            }
                            self.pinned = true;
                        }
                        Err(e) => self.wifi_note = Some(e),
                    },
                    ConnEvent::Bt { devices, scan } => {
                        self.bt_busy = false;
                        // The bar's Bluetooth panel lists paired devices first, then looks for
                        // nearby ones by itself.
                        if !scan && devices.is_ok() && crate::mbpanel::take_auto_scan() {
                            self.bt_busy = true;
                            crate::conn::list_bt(true);
                        }
                        match devices {
                            Ok(list) => {
                                if scan {
                                    self.bt_note = list.iter().all(|d| d.paired)
                                        .then(|| "No new devices found".into());
                                }
                                // Rows are indexed into this list. Drop hits from the old frame
                                // so a press held through a refresh cannot act on a different device.
                                self.hits.retain(|(_, act)| !matches!(act, Act::BtDev(_)));
                                if matches!(self.press, Some((Act::BtDev(_), _, _))) {
                                    self.press = None;
                                }
                                self.bt = list;
                            }
                            Err(e) => self.bt_note = Some(e),
                        }
                        self.update_tick();
                    }
                    ConnEvent::BtPaired { name, ok } => {
                        self.bt_note = Some(if ok { format!("Paired with {name}") } else { format!("Couldn't pair {name}") });
                    }
                }
                self.retarget();
                self.dirty = true;
            }
            WM_APP_QUICK => {
                self.radios = *unsafe { take::<crate::quick::Radios>(lp) };
                self.dirty = true;
            }
            WM_APP_SHOT => {
                let path = *unsafe { take::<String>(lp) };
                self.on_screenshot(path.clone());
                if self.kde_on && self.store.settings.phone_screens {
                    for p in self.androids() {
                        crate::kdeconnect::send_file(p.id, path.clone());
                    }
                }
            }
            WM_APP_KDE => {
                use crate::kdeconnect::Event;
                match *unsafe { take::<Event>(lp) } {
                    Event::Phones(list) => {
                        self.kde_phones = list;
                        if let Some(s) = &mut self.settings_win {
                            s.dirty = true;
                        }
                    }
                    Event::PairRequest { id, name } => {
                        if let Some((old, _)) = self.kde_pair.take() {
                            crate::kdeconnect::answer_pair(&old, false);
                        }
                        self.kde_pair = Some((id, name));
                        self.open_prompt();
                    }
                    Event::Paired { id, name, fingerprint } => {
                        if self.page == Page::Pair {
                            self.collapse(); // the QR did its job
                        }
                        self.store.settings.kde_paired.retain(|p| p[0] != id);
                        self.store.settings.kde_paired.push([id, name.clone(), fingerprint]);
                        self.store.save();
                        self.peek(PeekKind::Phone(format!("Paired with {name}"), "Clipboard syncs now".into()), 2600);
                        if let Some(s) = &mut self.settings_win {
                            s.dirty = true;
                        }
                    }
                    Event::Unpaired { id } => {
                        self.store.settings.kde_paired.retain(|p| p[0] != id);
                        self.store.save();
                    }
                    // Universal-Clipboard style: quiet, a short peek only
                    // Universal-Clipboard style: quiet unless asked for in Settings.
                    Event::Clipboard { name, text } => {
                        if self.store.settings.phone_clip_peek {
                            self.phone_text(text, format!("Clipboard · {name}"), 1600);
                        } else {
                            self.ignore_clip = sys::write_clipboard(self.hwnd, &text);
                            if self.store.settings.clipboard_history {
                                self.clips.retain(|c| *c != text);
                                self.clips.insert(0, text);
                                self.clips.truncate(CLIP_MAX);
                            }
                        }
                    }
                    Event::Text { name, text } => self.phone_text(text, format!("Copied · from {name}"), 2800),
                    Event::Received { name, path } => self.phone_file(path, &name),
                    Event::Notification { app, title, text } => {
                        if self.store.settings.notifications {
                            let head = if title.is_empty() { app.clone() } else { title };
                            let sub = if text.is_empty() { app } else { text };
                            let sub: String = sub.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect();
                            self.peek(PeekKind::Phone(head.chars().take(40).collect(), sub), 3600);
                        }
                    }
                    Event::Notice(title, detail) => self.peek(PeekKind::Phone(title, detail), 3600),
                    Event::Ping { name } => {
                        self.peek(PeekKind::Phone("Ping!".into(), format!("from {name}")), 2200);
                        self.react(crate::face::Expr::Surprised, 1400);
                    }
                    Event::Sent { to, error } => match error {
                        None => self.peek(PeekKind::Phone(format!("Sent to {to}"), "Done ✓".into()), 2200),
                        Some(e) => self.peek(PeekKind::Phone(e, String::new()), 3600),
                    },
                }
                self.share_sync();
                self.dirty = true;
            }
            WM_APP_OCR => {
                let text = *unsafe { take::<String>(lp) };
                let found = !text.trim().is_empty();
                if found {
                    sys::write_clipboard(self.hwnd, &text); // history picks it up like any copy
                }
                let one: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(48).collect();
                self.peek(PeekKind::Copied(if found { one } else { "No text found".into() }, found), 2600);
            }
            WM_HOTKEY if wp.0 as i32 == sys::HOTKEY_ID => {
                if self.expanded {
                    self.collapse();
                } else {
                    self.pinned = true;
                    self.expand();
                    unsafe {
                        let _ = SetForegroundWindow(self.hwnd);
                    }
                }
            }
            WM_KEYDOWN if !self.edit.focused && self.pinned && wp.0 as u16 == VK_ESCAPE.0 => {
                // Esc closes the innermost thing first: an armed confirm, a sub-view, then the notch.
                // It never answers a request (closing the notch declines it, as the phone expects).
                if self.confirm.take().is_some() {
                    self.dirty = true;
                } else if self.page == Page::Panel && self.panel_view > 0 {
                    self.activate(Act::PanelView(0), 0.0);
                } else {
                    self.collapse();
                }
            }
            WM_KEYDOWN if !self.edit.focused && self.expanded && matches!(VIRTUAL_KEY(wp.0 as u16), VK_LEFT | VK_RIGHT) && matches!(self.page, Page::Shelf | Page::Screenshots) => {
                let dir = if VIRTUAL_KEY(wp.0 as u16) == VK_RIGHT { 1.0 } else { -1.0 };
                self.strip_scroll(dir * crate::ui::TILE_STRIDE * 3.0);
            }
            WM_ACTIVATE if (wp.0 & 0xffff) as u32 == WA_INACTIVE => {
                if std::mem::take(&mut self.pinned) && !self.inside {
                    self.collapse();
                }
                return None;
            }
            WM_KEYDOWN if self.edit.focused => {
                if !self.edit_key(VIRTUAL_KEY(wp.0 as u16)) {
                    return None;
                }
            }
            WM_CHAR if self.edit.focused => {
                if let Some(c) = char::from_u32(wp.0 as u32) {
                    self.edit_char(c);
                }
            }
            WM_KILLFOCUS => {
                if self.edit.focused {
                    self.edit.focused = false;
                    self.dirty = true;
                    if !self.inside {
                        self.collapse();
                    }
                }
            }
            // Back from sleep: window lists and display layout may have changed under the dock.
            WM_POWERBROADCAST if wp.0 == 18 => crate::dock::sync(self), // PBT_APMRESUMEAUTOMATIC
            WM_POWERBROADCAST if wp.0 as u32 == PBT_POWERSETTINGCHANGE => {
                let s = unsafe { &*(lp.0 as *const POWERBROADCAST_SETTING) };
                let v = unsafe { std::ptr::read_unaligned(s.Data.as_ptr() as *const u32) };
                self.on_power(s.PowerSetting, v);
                return Some(LRESULT(1));
            }
            WM_CLIPBOARDUPDATE => self.on_clipboard(),
            WM_DPICHANGED | WM_DISPLAYCHANGE => {
                self.place();
                self.react(crate::face::Expr::Dizzy, 2200); // the screens moved: whoa
            }
            WM_SETTINGCHANGE => {
                self.apply_motion();
                self.high_contrast = sys::high_contrast();
                self.transparency = sys::transparency_enabled();
                // Light or dark switched (here or in Windows' Settings): every Piko window follows.
                let dark = crate::quick::dark_mode();
                if dark != self.dark {
                    self.dark = dark;
                    crate::settings::retheme(self);
                    crate::dock::touch(self);
                }
                // The taskbar switched light or dark: the tray mark follows.
                if lp.0 != 0 && unsafe { windows::core::PCWSTR(lp.0 as *const u16).to_string() }.is_ok_and(|t| t == "ImmersiveColorSet") {
                    sys::set_tray_icon(self.hwnd, self.store.settings.tray_icon);
                }
                self.update_tick();
                self.dirty = true;
            }
            WM_APP_MEDIA => {
                let snap = *unsafe { take::<Option<Snap>>(lp) };
                self.on_media(snap);
            }
            WM_APP_ART => {
                let d = unsafe { take::<Decoded>(lp) };
                if self.media.as_ref().is_some_and(|m| m.key == d.key) {
                    if d.w == 0 {
                        self.art = None;
                        self.accent = hex(0xFFFFFF, 1.0);
                    } else {
                        let c = sys::accent(&d.px);
                        self.accent = [c[0], c[1], c[2], 1.0];
                        self.art = Some(Image::new(d.w, d.h, d.px));
                    }
                    self.dirty = true;
                }
            }
            WM_APP_LYRICS => {
                let l = unsafe { take::<Lyrics>(lp) };
                if l.key == self.lyrics_key {
                    self.lyrics = Some(*l);
                    self.schedule_lyric();
                    self.retarget();
                }
            }
            WM_APP_THUMB => {
                let d = unsafe { take::<Decoded>(lp) };
                if d.w == 0 {
                    self.icon_req.remove(&d.key); // no icon yet: the next look asks again
                    return Some(LRESULT(0));
                }
                self.thumbs.insert(d.key, Image::new(d.w, d.h, d.px));
                crate::dock::touch(self);
                if self.thumbs.len() > 320 {
                    self.prune_thumbs();
                }
                self.dirty = true;
            }
            WM_APP_VOLUME => {
                let (v, m) = (wp.0 as f32 / 1000.0, lp.0 != 0);
                if (v - self.volume).abs() > 0.001 || m != self.muted {
                    if m && !self.muted {
                        self.react(crate::face::Expr::Wink, 2200); // muted: "shh"
                    }
                    self.volume = v;
                    self.muted = m;
                    self.level.to(if m { 0.0 } else { v }, anim::LEVEL);
                    if self.peek.as_ref().map(|p| &p.kind) != Some(&PeekKind::Volume) {
                        self.level.snap(if m { 0.0 } else { v });
                    }
                    // The bar's Control Center already shows it.
                    if crate::mbpanel::open_kind() != Some(crate::mbpanel::Kind::Control) {
                        self.peek(PeekKind::Volume, 1600);
                    }
                }
            }
            WM_APP_DEVICE => {
                let name = self.audio.as_mut().and_then(|a| a.rebind());
                if let Some(a) = &self.audio {
                    (self.volume, self.muted) = a.level();
                }
                if let Some(n) = name {
                    self.peek(PeekKind::Output(n), 2600);
                }
            }
            WM_APP_DEVICE_ON => {
                let id = *unsafe { take::<String>(lp) };
                if let Some(name) = self.audio.as_ref().and_then(|a| a.render_name(&id)) {
                    self.peek(PeekKind::Output(name), 2600);
                }
            }
            WM_APP_NET => {
                let n = *unsafe { take::<Net>(lp) };
                // A real change (not the first report): the address or network category may differ now.
                let moved = self.net.as_ref().is_some_and(|p| p.online != n.online || p.name != n.name);
                if let Some(prev) = &self.net {
                    if prev.online != n.online || (n.online && prev.name != n.name) {
                        let k = PeekKind::Net { online: n.online, name: if n.online { n.name.clone() } else { prev.name.clone() }, wifi: n.wifi || prev.wifi };
                        self.peek(k, 2600);
                    }
                }
                self.net = Some(n);
                if self.qs_on && moved {
                    let (visible, public) = (self.store.settings.qs_visible, self.store.settings.qs_public);
                    std::thread::spawn(move || crate::quickshare::set_visible(visible, public)); // COM + mDNS: off the UI thread
                }
            }
            WM_APP_CAPS => {
                self.caps = !self.caps;
                self.peek(PeekKind::Caps(self.caps), 1400);
                // Caps Lock tapped twice in a row: the companion giggles.
                self.caps_taps.retain(|t| t.elapsed().as_millis() < 1500);
                self.caps_taps.push(Instant::now());
                if self.caps_taps.len() >= 2 {
                    self.caps_taps.clear();
                    self.react(crate::face::Expr::Laugh, 2400);
                }
            }
            WM_APP_LANG => unsafe {
                SetTimer(Some(self.hwnd), T_LANG, 120, None);
            },
            WM_APP_FG => {
                sys::FG_PENDING.store(false, std::sync::atomic::Ordering::Relaxed);
                if wp.0 == 1 {
                    self.hkl = sys::fg_layout();
                }
                self.check_fullscreen();
                self.watch_fullscreen();
                crate::dock::foreground(self);
                crate::dock::dodge(self);
            }
            crate::dock::WM_DOCK_REFRESH => crate::dock::refresh_now(self),
            crate::dock::WM_DOCK_DODGE => crate::dock::dodge(self),
            crate::cornerhint::WM_CORNER => crate::cornerhint::on(wp.0, lp.0, self.anim_ok),
            crate::dock::taskband::WM_DOCK_PROGRESS => crate::dock::progress_changed(self),
            crate::dock::WM_DOCK_MIN => crate::dock::minimize_start(self, HWND(wp.0 as *mut _)),
            crate::dock::flight::WM_DOCK_FACE => crate::dock::flight::face_ready(),
            crate::dock::WM_DOCK_RESTORE => crate::dock::restore_start(self, HWND(wp.0 as *mut _)),
            WM_APP_DRAG if wp.0 == 2 => {
                let on = self.hit(x, y) == Some(Act::DropSend);
                if on != self.drop_send {
                    self.drop_send = on;
                    self.dirty = true;
                }
            }
            WM_APP_DRAG => {
                self.dragging_files = wp.0 == 1;
                self.drop_send = false;
                if self.dragging_files {
                    self.expand();
                    self.set_page(Page::Shelf);
                } else {
                    self.inside = false;
                    unsafe {
                        SetTimer(Some(self.hwnd), T_LEAVE, 1400, None);
                    }
                }
                self.dirty = true;
            }
            WM_APP_NOTES => {
                let b = *unsafe { take::<crate::notify::Batch>(lp) };
                self.note_icons.retain(|id, _| b.notes.iter().any(|n| n.id == *id));
                for n in &b.notes {
                    if let (Some((w, h, px)), false) = (&n.icon, self.note_icons.contains_key(&n.id)) {
                        let (w, h, px) = trim_alpha(*w, *h, px);
                        self.note_icons.insert(n.id, Image::new(w, h, px));
                    }
                }
                self.notes = b.notes;
                if let Some(id) = b.fresh.filter(|_| self.store.settings.notifications) {
                    if self.notes.iter().any(|n| n.id == id) {
                        self.peek(PeekKind::Note(id), 4500);
                    }
                }
                crate::dock::notes_changed(self);
                self.dirty = true;
            }
            WM_APP_PRIVACY => {
                let p = *unsafe { take::<sys::Privacy>(lp) };
                if self.store.settings.privacy_dots {
                    if let (None, Some(app)) = (&self.privacy.cam, &p.cam) {
                        self.peek(PeekKind::Privacy { cam: true, app: app.clone() }, 2600);
                    } else if let (None, Some(app)) = (&self.privacy.mic, &p.mic) {
                        self.peek(PeekKind::Privacy { cam: false, app: app.clone() }, 2600);
                    }
                }
                self.privacy = p;
                self.dirty = true;
            }
            WM_APP_DROP => {
                let files = *unsafe { take::<Vec<String>>(lp) };
                if std::mem::take(&mut self.drop_send) {
                    self.send_files(files);
                    return Some(LRESULT(0));
                }
                for f in files {
                    if !self.store.shelf.contains(&f) {
                        sys::spawn_thumb(path_key(&f), f.clone());
                        self.store.shelf.insert(0, f);
                    }
                }
                self.store.shelf.truncate(store::SHELF_MAX);
                self.store.save();
                self.share_sync();
                self.dirty = true;
            }
            WM_APP_PHONE => {
                use crate::share::Incoming;
                match *unsafe { take::<Incoming>(lp) } {
                    Incoming::Text(t) => {
                        self.ignore_clip = sys::write_clipboard(self.hwnd, &t);
                        if self.store.settings.clipboard_history {
                            self.clips.retain(|c| *c != t);
                            self.clips.insert(0, t.clone());
                            self.clips.truncate(CLIP_MAX);
                        }
                        let one: String = t.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(48).collect();
                        self.peek(PeekKind::Phone(one, "Copied from phone".into()), 2600);
                    }
                    Incoming::File(p) => {
                        self.store.shelf.retain(|x| *x != p);
                        sys::spawn_thumb(path_key(&p), p.clone());
                        self.store.shelf.insert(0, p.clone());
                        self.store.shelf.truncate(store::SHELF_MAX);
                        self.store.save();
                        let name = std::path::Path::new(&p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        self.peek(PeekKind::Phone(name, "From phone".into()), 2600);
                    }
                    Incoming::Ping => {
                        self.peek(PeekKind::Phone("Ping!".into(), "from your phone".into()), 2200);
                        self.react(crate::face::Expr::Surprised, 1400);
                    }
                }
                self.share_sync();
                self.dirty = true;
            }
            m if self.handle_module_msg(m, wp, lp) => {}
            _ => return None,
        }
        Some(LRESULT(0))
    }

    fn on_move(&mut self, x: f32, y: f32) {
        self.mouse = (x, y);
        let [sx, sy, sw, sh] = self.shape_rect();
        let inside = x >= sx && x < sx + sw && y >= sy && y < sy + sh;
        if inside && !self.tracking {
            let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: self.hwnd, dwHoverTime: 0 };
            unsafe {
                let _ = TrackMouseEvent(&mut t);
            }
            self.tracking = true;
        }
        if inside != self.inside {
            self.inside = inside;
            if inside {
                self.wake();
            }
            if !self.expanded {
                self.retarget();
            }
            unsafe {
                if inside {
                    let _ = KillTimer(Some(self.hwnd), T_LEAVE);
                    if !self.expanded {
                        if self.store.settings.hover_delay_ms == 0 {
                            self.expand(); // instant, like the macOS notch
                        } else {
                            SetTimer(Some(self.hwnd), T_HOVER, self.store.settings.hover_delay_ms, None);
                        }
                    }
                } else {
                    let _ = KillTimer(Some(self.hwnd), T_HOVER);
                    SetTimer(Some(self.hwnd), T_LEAVE, self.store.settings.close_delay_ms, None);
                }
            }
        }
        if let Some((act @ (Act::ShelfItem(_) | Act::Clip(_) | Act::ShotOpen(_) | Act::DlOpen(_)), px, py)) = self.press {
            if (x - px).abs() + (y - py).abs() > 6.0 {
                self.press = None;
                unsafe {
                    let _ = ReleaseCapture();
                }
                match act {
                    Act::ShelfItem(i) => {
                        if let Some(p) = self.store.shelf.get(i).cloned() {
                            crate::defer_drag(p);
                        }
                    }
                    Act::Clip(i) => {
                        if let Some(t) = self.clip_text(i) {
                            crate::defer(crate::Deferred::DragText(t));
                        }
                    }
                    // Screenshots and downloads drag out like files from Explorer.
                    Act::ShotOpen(i) => {
                        if let Some(p) = self.shots.get(i).cloned() {
                            crate::defer_drag(p);
                        }
                    }
                    Act::DlOpen(i) => {
                        if let Some(d) = self.dl.recent.get(i) {
                            crate::defer_drag(d.path.clone());
                        }
                    }
                    _ => {}
                }
            }
        }
        if self.scrub.is_some() {
            self.scrub = Some(x);
            self.dirty = true;
        }
        if let Some((Act::QSlider(k), _, _)) = self.press {
            self.quick_slide(k, x);
        }
        if let Some((Act::MixVol(i), _, _)) = self.press {
            self.mix_slide(i, x, false);
        }
        let hot = if self.expanded && inside { self.hit(x, y) } else { None };
        if hot != self.hot {
            self.hot = hot;
            self.dirty = true;
        }
    }

    fn on_timer(&mut self, id: usize) {
        match id {
            T_METER => {
                let peak = self.audio.as_ref().map_or(0.0, |a| a.peak());
                self.eq = eq_step(self.eq, peak, &mut self.eq_seed);
                self.gfx.bar_levels(&self.eq, METER_MS + 15);
            }
            T_HOVER => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), T_HOVER);
                }
                if self.inside {
                    self.expand();
                }
            }
            T_LEAVE => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), T_LEAVE);
                }
                self.maybe_collapse();
            }
            T_PEEK => {
                if self.peek.as_ref().is_none_or(|p| now_ms() + 30 >= p.until) {
                    self.end_peek();
                }
            }
            T_TICK => self.dirty = true,
            T_SCHED => self.check_due(),
            T_LYRIC_DEMO => self.end_lyrics_demo(),
            T_CAL => self.refresh_calendar(true),
            T_FS => self.check_fullscreen(),
            T_COVER if self.dock.is_none() && self.menubar.is_none() => unsafe {
                let _ = KillTimer(Some(self.hwnd), T_COVER);
            },
            T_COVER => {
                crate::dock::recheck(self);
                crate::menubar::recheck(self);
            }
            T_UNSUMMON => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), T_UNSUMMON);
                }
                if !self.expanded {
                    self.summoned = false;
                    self.check_fullscreen();
                }
            }
            T_LS => {
                // Nobody answered in time; the phone has been told "declined" already.
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), T_LS);
                }
                if let Some((id, _)) = self.kde_pair.take() {
                    crate::kdeconnect::answer_pair(&id, false);
                }
                self.ls_incoming = None;
                if let Some(q) = self.qs_incoming.take() {
                    crate::quickshare::decide(q.id, false);
                }
                if self.page == Page::Incoming {
                    self.collapse();
                }
            }
            T_LYRIC => {
                let was = self.compact_identity();
                self.schedule_lyric();
                if self.compact_identity() != was {
                    self.retarget();
                }
                self.dirty = true;
            }
            T_CLOCK => {
                self.dirty = true;
                self.schedule_clock();
                if crate::store::local_at(now_ms()).hhmm().ends_with(":00") {
                    self.react(crate::face::Expr::Surprised, 1300); // on the hour: "ding!"
                }
            }
            T_UPDATE => self.check_updates(),
            T_REST => {
                if self.idle_pill() {
                    self.rest = (self.rest + 1).min(2);
                    unsafe {
                        if self.rest == 1 {
                            SetTimer(Some(self.hwnd), T_REST, 240_000, None);
                        } else {
                            let _ = KillTimer(Some(self.hwnd), T_REST);
                        }
                    }
                    if self.rest == 2 {
                        // A yawn on the way to dozing off (it relaxes into Doze afterwards).
                        self.set_expr(crate::face::Expr::Yawn, crate::face::Expr::Yawn.hold_ms());
                    } else {
                        let e = self.rest_expr();
                        self.set_expr(e, 0);
                    }
                    self.schedule_blink();
                    self.retarget();
                }
            }
            T_BLINK => match self.rest {
                1 => {
                    let r = (self.born.elapsed().as_nanos() / 7 % 1_000_003) as u32;
                    if r % 100 < 40 || self.expr != crate::face::Expr::Neutral {
                        self.blink.snap(1.0);
                        self.blink.to(0.0, anim::spring(0.24, 0.0));
                    } else if r % 100 < 62 && self.glance_at_cursor() {
                        // looked toward where the cursor went
                    } else {
                        let t = crate::store::local_at(now_ms());
                        let m = crate::face::Moment { hour: t.hour as u32, dow: t.dow as u32, month: t.month as u32, day: t.day as u32 };
                        let e = crate::face::idle_pick(r / 100, &m);
                        self.set_expr(e, e.hold_ms());
                    }
                    self.schedule_blink();
                }
                2 => {
                    self.float_z();
                    unsafe {
                        SetTimer(Some(self.hwnd), T_BLINK, 2600, None);
                    }
                }
                _ => unsafe {
                    let _ = KillTimer(Some(self.hwnd), T_BLINK);
                },
            },
            T_MOOD => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), T_MOOD);
                }
                let e = self.rest_expr();
                self.set_expr(e, 0);
            }
            T_PEEKS => self.next_demo_peek(),
            T_CONFIRM => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), T_CONFIRM);
                }
                self.confirm = None;
                self.dirty = true;
            }
            T_NOTE_SAVE => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), T_NOTE_SAVE);
                }
                self.store.save();
            }
            T_SERVERS => crate::sysmon::scan_servers(),
            T_PREVIEW => {
                self.preview_step += 1;
                let n = crate::face::SHOWCASE.len() as u8;
                match self.preview_step {
                    2 => {
                        self.blink.snap(1.0);
                        self.blink.to(0.0, anim::spring(0.24, 0.0));
                    }
                    s if (3..3 + n).contains(&s) => self.set_expr(crate::face::SHOWCASE[(s - 3) as usize], 0),
                    s if s == 3 + n || s == 4 + n => {
                        self.set_expr(crate::face::Expr::Doze, 0);
                        self.float_z();
                    }
                    s if s == 5 + n => {
                        self.set_expr(crate::face::Expr::Wave, 0);
                        self.wobble.kick(180.0, anim::WOBBLE);
                    }
                    _ => {
                        self.preview_step = 0;
                        self.set_expr(crate::face::Expr::Neutral, 0);
                        unsafe {
                            let _ = KillTimer(Some(self.hwnd), T_PREVIEW);
                        }
                    }
                }
                self.retarget();
            }
            T_WAVE => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), T_WAVE);
                }
                self.waving = false;
                let e = self.rest_expr();
                self.set_expr(e, 0);
                self.retarget();
            }
            T_LANG => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), T_LANG);
                }
                let h = sys::fg_layout();
                if h != self.hkl && h != 0 {
                    if self.hkl != 0 {
                        let (name, code) = sys::layout_name(h);
                        self.peek(PeekKind::Lang(name, code), 1600);
                    }
                    self.hkl = h;
                }
            }
            id if id == T_TICK + 100 => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), id);
                }
                self.copied = None;
                self.dirty = true;
            }
            _ => {}
        }
    }

    fn on_power(&mut self, guid: windows::core::GUID, v: u32) {
        let first = self.power_since.elapsed() < std::time::Duration::from_millis(1500);
        if guid == GUID_ACDC_POWER_SOURCE {
            let ac = v == 0;
            self.battery = sys::battery();
            if !first && self.battery.0 {
                if ac {
                    // Charging: the fill sweeps up from empty to the current level.
                    self.level.snap(0.0);
                    self.level.to(self.battery.1 as f32 / 100.0, anim::spring(1.1, 0.0));
                }
                self.peek(PeekKind::Power { charging: ac, pct: self.battery.1 }, 2600);
                if ac {
                    self.react(crate::face::Expr::Love, 2600); // plugged in: heart eyes
                }
            }
        } else if guid == GUID_BATTERY_PERCENTAGE_REMAINING {
            let old = self.battery.1;
            self.battery = sys::battery();
            let pct = v.min(100) as u8;
            self.battery.1 = pct;
            if !first && !self.battery.2 && ((old > 20 && pct <= 20) || (old > 10 && pct <= 10)) {
                self.peek(PeekKind::LowBattery(pct), 4000);
                self.react(crate::face::Expr::Sad, 3200);
            }
        } else if guid == GUID_POWER_SAVING_STATUS {
            // Battery saver: decorative motion (waveform, breathing, wave) pauses; function never does.
            self.saver = v != 0;
            self.update_tick();
        } else if guid == GUID_VIDEO_CURRENT_MONITOR_BRIGHTNESS {
            let b = v.min(100) as f32 / 100.0;
            // Dragging the panel slider: Windows' echoes arrive late; ignore them so the knob
            // never jumps back, and no brightness peek while the panel already shows it.
            let shown = (self.expanded && self.page == Page::Panel) || crate::mbpanel::open_kind() == Some(crate::mbpanel::Kind::Control);
            if matches!(self.press, Some((Act::QSlider(0), _, _))) || shown {
                if !matches!(self.press, Some((Act::QSlider(0), _, _))) {
                    self.brightness = b;
                }
                self.dirty = true;
                return;
            }
            if !first && (b - self.brightness).abs() > 0.001 {
                if self.peek.as_ref().map(|p| &p.kind) != Some(&PeekKind::Brightness) {
                    self.level.snap(self.brightness);
                }
                self.level.to(b, anim::LEVEL);
                self.peek(PeekKind::Brightness, 1600);
            }
            self.brightness = b;
        }
        self.dirty = true;
    }

    fn on_clipboard(&mut self) {
        if std::mem::take(&mut self.ignore_clip) || !(self.store.settings.clipboard_history || self.kde_on) {
            return;
        }
        let Some(text) = sys::read_clipboard(self.hwnd) else { return };
        if text.trim().is_empty() || text.len() > 20_000 {
            return;
        }
        if self.kde_on {
            crate::kdeconnect::clipboard(&text); // Universal-Clipboard style: paired phones get it too
        }
        if !self.store.settings.clipboard_history {
            return;
        }
        self.clips.retain(|c| *c != text);
        self.clips.insert(0, text);
        self.clips.truncate(CLIP_MAX);
        self.share_sync();
        self.react(crate::face::Expr::Surprised, 1400); // copied something: ooh
        self.dirty = true;
    }

    fn on_media(&mut self, snap: Option<Snap>) {
        let old_key = self.media.as_ref().map(|m| m.key);
        if snap.as_ref().map(|s| s.key) != old_key {
            self.art = None;
            self.accent = hex(0xFFFFFF, 1.0);
        }
        let new_track = snap.as_ref().is_some_and(|s| Some(s.key) != old_key && s.playing && old_key.is_some());
        self.media = snap;
        if new_track && !self.expanded && self.store.settings.track_peek {
            self.peek(PeekKind::Track, 2600);
        }
        self.maybe_fetch_lyrics();
        self.schedule_lyric();
        // Retarget on any change: play/pause, track, or seek (which can change the sung line).
        self.retarget();
        self.update_tick();
        self.dirty = true;
    }
}

/// One equaliser step from the output's peak level: a centre-weighted spread with a little
/// noise per bar, fast to rise and slower to fall (like a VU meter), resting as dots in silence.
fn eq_step(prev: [f32; 5], peak: f32, seed: &mut u32) -> [f32; 5] {
    const SHAPE: [f32; 5] = [0.62, 0.9, 1.0, 0.84, 0.58];
    // Perceptual: quiet music still moves the bars; 0.02 and below is silence.
    let v = ((peak - 0.02).max(0.0) / 0.98).powf(0.55);
    let mut out = prev;
    for (i, o) in out.iter_mut().enumerate() {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 17;
        *seed ^= *seed << 5;
        let noise = 0.7 + 0.6 * (*seed % 1000) as f32 / 1000.0;
        let t = (v * SHAPE[i] * noise).min(1.0);
        *o += (t - *o) * if t > *o { 0.75 } else { 0.3 };
    }
    out
}

/// Crop an icon to its visible pixels (plus a 1 px margin): app logos often sit small inside a
/// large transparent canvas, and would draw as a tiny dot. Premultiplied BGRA, row-major.
pub(crate) fn trim_alpha(w: u32, h: u32, px: &[u8]) -> (u32, u32, Vec<u8>) {
    let (w_, h_) = (w as usize, h as usize);
    let visible = |x: usize, y: usize| px.get((y * w_ + x) * 4 + 3).is_some_and(|a| *a > 8);
    let rows: Vec<usize> = (0..h_).filter(|&y| (0..w_).any(|x| visible(x, y))).collect();
    let cols: Vec<usize> = (0..w_).filter(|&x| (0..h_).any(|y| visible(x, y))).collect();
    let (Some(&y0), Some(&y1), Some(&x0), Some(&x1)) = (rows.first(), rows.last(), cols.first(), cols.last()) else { return (w, h, px.to_vec()) };
    // Keep it square so it isn't stretched, centred on the visible part.
    let side = (x1 - x0).max(y1 - y0) + 3;
    if side + 2 >= w_.min(h_) {
        return (w, h, px.to_vec()); // already fills its canvas
    }
    let (cx, cy) = ((x0 + x1) / 2, (y0 + y1) / 2);
    let ox = cx.saturating_sub(side / 2).min(w_ - side);
    let oy = cy.saturating_sub(side / 2).min(h_ - side);
    let mut out = Vec::with_capacity(side * side * 4);
    for y in oy..oy + side {
        out.extend_from_slice(&px[(y * w_ + ox) * 4..(y * w_ + ox + side) * 4]);
    }
    (side as u32, side as u32, out)
}

/// How much of its square an icon's shape may cover and still draw full size (Apple's icon grid:
/// a full-bleed square plate comes out at ~85 %, a circle ~96 %).
const ICON_AREA: f32 = 0.72;

/// An app icon cropped to what shows, then given back a transparent margin by how much of its
/// square its shape covers, so all icons look the same size (Android's `IconNormalizer`, Apple's
/// grid): a solid square plate (WhatsApp) is drawn smaller than a shield (Brave) or a wide bar
/// (Terminal), which would otherwise look smaller. The shape's area is measured row by row,
/// between its outermost solid pixels (holes in a logo don't count).
pub(crate) fn normalize_icon(w: u32, h: u32, px: &[u8]) -> (u32, u32, Vec<u8>) {
    let (w, h, px) = trim_alpha(w, h, px);
    let (w_, h_) = (w as usize, h as usize);
    let mut area = 0usize;
    for y in 0..h_ {
        let row = &px[y * w_ * 4..(y + 1) * w_ * 4];
        let solid = |x: &usize| row[x * 4 + 3] > 128;
        if let (Some(l), Some(r)) = ((0..w_).find(solid), (0..w_).rev().find(solid)) {
            area += r - l + 1;
        }
    }
    let cover = area as f32 / (w_ * h_).max(1) as f32;
    let scale = (ICON_AREA / cover.max(1e-3)).sqrt().min(1.0);
    let side = ((w_.max(h_) as f32 / scale).round() as usize).max(w_.max(h_));
    if side <= w_.max(h_) + 1 {
        return (w, h, px);
    }
    // The same pixels, centred on a bigger transparent square: no resampling, no blur.
    let (ox, oy) = ((side - w_) / 2, (side - h_) / 2);
    let mut out = vec![0u8; side * side * 4];
    for y in 0..h_ {
        let d = ((oy + y) * side + ox) * 4;
        out[d..d + w_ * 4].copy_from_slice(&px[y * w_ * 4..(y + 1) * w_ * 4]);
    }
    (side as u32, side as u32, out)
}

pub(crate) fn monitor_scale(mon: HMONITOR) -> f32 {
    let (mut x, mut y) = (96u32, 96u32);
    unsafe {
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut x, &mut y);
    }
    x as f32 / 96.0
}

/// `PIKO_TRACE=1`: log frame interval / draw cost / height to %TEMP%\piko-trace.txt,
/// flushed whenever an animation settles. Off (one env lookup) otherwise.
fn tracing() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("PIKO_TRACE").is_some())
}

/// Message handlers that block the UI thread long enough to drop a frame.
pub fn trace_slow(msg: u32, wp: usize, secs: f32) {
    if tracing() {
        // Histogram of handled messages (timers by id), written every 10 s to piko-msgs.txt:
        // shows what keeps the UI thread busy when nothing is drawn.
        thread_local!(static H: std::cell::RefCell<(Instant, HashMap<(u32, usize), (u32, f32)>)> = std::cell::RefCell::new((Instant::now(), HashMap::new())));
        H.with(|h| {
            let mut h = h.borrow_mut();
            let e = h.1.entry((msg, if msg == WM_TIMER || msg >= 0xFFFE { wp } else { 0 })).or_insert((0, 0.0));
            e.0 += 1;
            e.1 += secs;
            if h.0.elapsed().as_secs() >= 10 {
                let mut rows: Vec<_> = h.1.drain().collect();
                rows.sort_by(|a, b| b.1 .1.total_cmp(&a.1 .1));
                let text: String = rows.iter().map(|((m, w), (n, s))| format!("0x{m:04X} wp {w}: {n} msgs, {:.1} ms\n", s * 1000.0)).collect();
                let _ = std::fs::write(std::env::temp_dir().join("piko-msgs.txt"), text);
                h.0 = Instant::now();
            }
        });
    }
    if secs > 0.004 && tracing() {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(std::env::temp_dir().join("piko-slow.txt")) {
            let _ = writeln!(f, "msg 0x{msg:04X} wp {wp} took {:.1} ms", secs * 1000.0);
        }
    }
}

fn trace_frame(dt: f32, cost: f32, h: f32, moving: bool) {
    if !tracing() {
        return;
    }
    thread_local!(static BUF: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) });
    BUF.with(|b| {
        let mut b = b.borrow_mut();
        b.push_str(&format!("{:.2} {:.2} {:.1}
", dt * 1000.0, cost * 1000.0, h));
        if !moving && !b.is_empty() {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(std::env::temp_dir().join("piko-trace.txt")) {
                let _ = writeln!(f, "{b}--");
            }
            b.clear();
        }
    });
}

/// QR modules (row-major) for the pairing URL.
pub(crate) fn qr_modules(url: &str) -> Option<(usize, Vec<bool>)> {
    let q = qrcodegen::QrCode::encode_text(url, qrcodegen::QrCodeEcc::Medium).ok()?;
    let n = q.size() as usize;
    Some((n, (0..n * n).map(|i| q.get_module((i % n) as i32, (i / n) as i32)).collect()))
}

/// Integration: the real `App` on a hidden window, driven by the exact messages
/// Windows events produce, checking which overlay results. Isolated from the
/// user's data by pointing %APPDATA% at a temp folder.
#[cfg(test)]
mod tests {
    #[test]
    fn equaliser_follows_the_level() {
        let mut seed = 7;
        let mut eq = [0.0; 5];
        for _ in 0..10 {
            eq = super::eq_step(eq, 0.8, &mut seed);
        }
        assert!(eq.iter().all(|v| *v > 0.3 && *v <= 1.0), "loud music lifts every bar: {eq:?}");
        assert!(eq[2] > eq[0] * 0.8, "centre-weighted: {eq:?}");
        let loud = eq;
        eq = super::eq_step(eq, 0.0, &mut seed);
        assert!(eq.iter().zip(loud).all(|(a, b)| *a < b && *a > b * 0.5), "falls, but not at once: {eq:?}");
        for _ in 0..40 {
            eq = super::eq_step(eq, 0.0, &mut seed);
        }
        assert!(eq.iter().all(|v| *v < 0.01), "silence rests as dots: {eq:?}");
    }

    #[test]
    fn icons_lose_their_empty_margins() {
        // 16x16 canvas with a 4x4 opaque square at (6..10, 6..10).
        let mut px = vec![0u8; 16 * 16 * 4];
        for y in 6..10 {
            for x in 6..10 {
                px[(y * 16 + x) * 4 + 3] = 255;
            }
        }
        let (w, h, out) = super::trim_alpha(16, 16, &px);
        assert_eq!((w, h), (6, 6));
        assert_eq!(out.len(), 6 * 6 * 4);
        assert!(out.chunks(4).filter(|p| p[3] == 255).count() == 16, "all visible pixels kept");
        // A full icon is left alone; an empty one too.
        let full = vec![255u8; 8 * 8 * 4];
        assert_eq!(super::trim_alpha(8, 8, &full).0, 8);
        // A full square plate gets a margin (~85 %); a disc barely (~96 %); a thin bar none.
        let shape = |inside: &dyn Fn(f32, f32) -> bool| -> Vec<u8> {
            (0..100 * 100).flat_map(|i| if inside((i % 100) as f32 - 49.5, (i / 100) as f32 - 49.5) { [255u8; 4] } else { [0u8; 4] }).collect()
        };
        let plate = super::normalize_icon(100, 100, &shape(&|_, _| true));
        assert!((plate.0 as f32 * 0.85 - 100.0).abs() < 2.0, "plate drawn at 85 %: {}", plate.0);
        assert_eq!(&plate.2[0..4], &[0, 0, 0, 0], "its new margin is clear");
        let disc = super::normalize_icon(100, 100, &shape(&|x, y| x * x + y * y < 50.0 * 50.0));
        assert!(disc.0 > 100 && (disc.0 as f32) < 106.0, "disc nearly full size: {}", disc.0);
        let bar = super::normalize_icon(100, 100, &shape(&|_, y| y.abs() < 30.0));
        assert_eq!(bar.0, 100, "a wide bar already looks small: unchanged");
        assert_eq!(super::trim_alpha(8, 8, &[0u8; 256]).0, 8);
    }

    #[test]
    fn editor_selects_undoes_and_redoes() {
        let mut e = super::Editor::default();
        e.insert("hello world");
        e.move_to(5, false);
        e.move_to(11, true); // select " world"
        assert_eq!(e.selected().as_deref(), Some(" world"));
        e.insert("!"); // typing replaces the selection
        assert_eq!(e.text.iter().collect::<String>(), "hello!");
        e.undo();
        assert_eq!(e.text.iter().collect::<String>(), "hello world");
        e.redo();
        assert_eq!(e.text.iter().collect::<String>(), "hello!");
        e.select_all();
        e.backspace(false);
        assert!(e.text.is_empty());
        e.insert("one two three");
        e.backspace(true); // Ctrl+Backspace
        assert_eq!(e.text.iter().collect::<String>(), "one two ");
        e.insert(&"x".repeat(400));
        assert_eq!(e.text.len(), super::Editor::MAX, "never longer than the limit");
    }

    use super::*;
    use windows::Win32::System::Power::POWERBROADCAST_SETTING;

    fn boxed<T>(v: T) -> LPARAM {
        LPARAM(Box::into_raw(Box::new(v)) as isize)
    }

    fn kind(a: &App) -> Option<PeekKind> {
        a.peek.as_ref().map(|p| p.kind.clone())
    }

    fn power(a: &mut App, guid: windows::core::GUID, v: u32) {
        // POWERBROADCAST_SETTING is variable-length: GUID, DataLength, Data[].
        #[repr(C)]
        struct Setting {
            guid: windows::core::GUID,
            len: u32,
            data: u32,
        }
        let s = Setting { guid, len: 4, data: v };
        let _ = std::mem::size_of::<POWERBROADCAST_SETTING>();
        a.handle(WM_POWERBROADCAST, WPARAM(PBT_POWERSETTINGCHANGE as usize), LPARAM(&s as *const _ as isize));
    }

    #[test]
    fn os_events_become_the_right_overlays() {
        unsafe {
            let _ = windows::Win32::System::Ole::OleInitialize(None);
        }
        let hwnd = crate::create_window().expect("window");
        let mut a = App::new(hwnd).expect("app");
        assert!(a.store.settings.peeks, "defaults in an isolated store");

        // Volume change → level overlay.
        a.handle(WM_APP_VOLUME, WPARAM(420), LPARAM(0));
        assert_eq!(kind(&a), Some(PeekKind::Volume));
        assert!((a.volume - 0.42).abs() < 1e-3);

        // Caps Lock toggles.
        a.handle(WM_APP_CAPS, WPARAM(0), LPARAM(0));
        assert!(matches!(kind(&a), Some(PeekKind::Caps(_))));

        // Network: first report is the baseline, a drop then peeks, and so does reconnect.
        a.peek = None;
        a.handle(WM_APP_NET, WPARAM(0), boxed(Net { online: true, wifi: true, name: "Home".into() }));
        assert_eq!(kind(&a), None, "baseline must not peek");
        a.handle(WM_APP_NET, WPARAM(0), boxed(Net { online: false, wifi: false, name: String::new() }));
        assert!(matches!(kind(&a), Some(PeekKind::Net { online: false, .. })));
        a.handle(WM_APP_NET, WPARAM(0), boxed(Net { online: true, wifi: true, name: "Home".into() }));
        assert!(matches!(kind(&a), Some(PeekKind::Net { online: true, .. })));

        // Brightness: on this laptop Windows sends no initial value, so the very first
        // notification is a real change and must peek (the old "skip the first one"
        // logic swallowed it).
        a.peek = None;
        a.power_since = Instant::now() - std::time::Duration::from_secs(5);
        power(&mut a, GUID_VIDEO_CURRENT_MONITOR_BRIGHTNESS, 65);
        assert_eq!(kind(&a), Some(PeekKind::Brightness), "first real change must show");
        // Values inside the registration window are baselines (no peek)…
        a.peek = None;
        a.power_since = Instant::now();
        power(&mut a, GUID_VIDEO_CURRENT_MONITOR_BRIGHTNESS, 60);
        assert_eq!(kind(&a), None);
        // …and the very first real change afterwards does peek (the bug that was fixed).
        a.power_since = Instant::now() - std::time::Duration::from_secs(5);
        power(&mut a, GUID_VIDEO_CURRENT_MONITOR_BRIGHTNESS, 70);
        assert_eq!(kind(&a), Some(PeekKind::Brightness));
        assert!((a.brightness - 0.70).abs() < 1e-3);

        // Camera starts → privacy peek naming the app; dots follow the state.
        a.peek = None;
        a.handle(WM_APP_PRIVACY, WPARAM(0), boxed(sys::Privacy { cam: Some("Zoom".into()), mic: None }));
        assert_eq!(kind(&a), Some(PeekKind::Privacy { cam: true, app: "Zoom".into() }));
        assert!(a.privacy.cam.is_some());

        // New notification → pill for exactly that one.
        let note = crate::notify::Note { id: 7, app: "Chat".into(), title: "Hi".into(), body: "there".into(), at_ms: now_ms(), icon: None, aumid: String::new() };
        a.handle(WM_APP_NOTES, WPARAM(0), boxed(crate::notify::Batch { notes: vec![note], fresh: Some(7) }));
        assert_eq!(kind(&a), Some(PeekKind::Note(7)));

        // A pin never outlives the open island: any way of closing it (here, as when a
        // notification is clicked) leaves hover-to-open able to close again.
        a.pinned = true;
        a.expand();
        a.collapse();
        assert!(!a.pinned, "closing unpins");
        a.inside = false;
        a.expand();
        a.maybe_collapse();
        assert!(!a.expanded, "a hover-open closes once the pointer is gone");
        // Asked to open (pinned) while hidden for a full-screen app: nothing opens, nothing stays pinned.
        a.hidden = true;
        a.pinned = true;
        a.expand();
        assert!(!a.expanded && !a.pinned, "no pin left behind while hidden");
        a.hidden = false;

        // A reminder that arrives while the island is open waits, then shows on close.
        a.peek = None;
        a.expand();
        assert!(a.expanded);
        a.peek(PeekKind::Reminder("Stretch".into()), 3000);
        assert_eq!(kind(&a), None, "no peek over the open island");
        a.collapse();
        assert_eq!(kind(&a), Some(PeekKind::Reminder("Stretch".into())), "shown once it closes");

        // Peeks switched off: system overlays stay quiet, reminders still come through.
        a.peek = None;
        a.store.settings.peeks = false;
        a.handle(WM_APP_VOLUME, WPARAM(500), LPARAM(0));
        assert_eq!(kind(&a), None);
        a.peek(PeekKind::Reminder("Drink".into()), 3000);
        assert_eq!(kind(&a), Some(PeekKind::Reminder("Drink".into())));

        // Calendar: an event inside the reminder lead time peeks once, and lists in To-do.
        a.peek = None;
        a.store.settings.peeks = true;
        let t0 = now_ms();
        a.events = vec![crate::calendar::Event { start: t0 + 5 * 60_000, end: t0 + 35 * 60_000, title: "Design review".into(), all_day: false, join: None }];
        a.store.settings.cal_remind_min = 10;
        a.check_due();
        assert_eq!(kind(&a), Some(PeekKind::Event("Design review".into(), "in 5 min".into())));
        a.peek(PeekKind::Reminder("Stretch".into()), 3000);
        assert_eq!(kind(&a), Some(PeekKind::Event("Design review".into(), "in 5 min".into())), "a second reminder waits");
        // Direct input (a volume key) shows at once; the interrupted reminder comes back after it.
        a.handle(WM_APP_VOLUME, WPARAM(300), LPARAM(0));
        assert_eq!(kind(&a), Some(PeekKind::Volume), "direct input is immediate");
        a.end_peek();
        assert_eq!(kind(&a), Some(PeekKind::Event("Design review".into(), "in 5 min".into())), "the interrupted one returns");
        a.end_peek();
        assert_eq!(kind(&a), Some(PeekKind::Reminder("Stretch".into())), "then the queued one");
        a.peek = None;
        a.queue.clear();
        a.check_due();
        assert_eq!(kind(&a), None, "a reminder fires once");
        assert_eq!(a.upcoming_events(t0).len(), 1);
        a.events.clear();

        // Swipe: one sideways swipe moves one page, a long fling still moves only one.
        a.expand();
        a.set_page(Page::Media);
        let first = a.pages()[1];
        a.handle(0x020E, WPARAM((60u32 << 16) as usize), LPARAM(0));
        a.handle(0x020E, WPARAM((70u32 << 16) as usize), LPARAM(0));
        a.handle(0x020E, WPARAM((240u32 << 16) as usize), LPARAM(0));
        assert_eq!(a.page, first, "one step");
        a.collapse();

        // Tab bar: the user's favourites in order, unknown ids and duplicates skipped, at most
        // eight, never empty. Every module stays reachable from More.
        let saved = a.store.settings.tabs.clone();
        a.store.settings.tabs = ["notes", "nonsense", "shelf", "notes"].map(String::from).to_vec();
        assert_eq!(a.pages(), vec![Page::Notes, Page::Shelf]);
        a.store.settings.tabs.clear();
        assert_eq!(a.pages(), vec![Page::Media], "nothing pinned falls back to one tab");
        a.store.settings.tabs = saved;
        assert_eq!(MODULES.len(), 21);
        for m in MODULES {
            assert_eq!(Page::from_id(m.id()), Some(m), "{m:?} round-trips");
        }

        // Open, then close: once the animation stops, the click region must already be
        // the closed pill. A stale expanded region swallows right-clicks on the desktop.
        a.peek = None;
        let settle = |a: &mut App| {
            for _ in 0..600 {
                if !a.needs_frame() {
                    return;
                }
                a.frame();
                std::thread::sleep(std::time::Duration::from_millis(4));
                // Like the real loop: pump so the compositor commits each frame (unpumped
                // surface updates pile up until BeginDraw refuses with E_OUTOFMEMORY).
                unsafe {
                    let mut m = MSG::default();
                    while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&m);
                        DispatchMessageW(&m);
                    }
                }
            }
            panic!("animation never settled");
        };
        a.expand();
        settle(&mut a);
        let open = a.region;
        a.collapse();
        settle(&mut a);
        let after = a.region;
        a.update_region(true);
        assert_eq!(after, a.region, "region left stale after closing (open was {open:?})");
        assert!(after.3 < open.3, "closed region {after:?} should be shorter than open {open:?}");

        // Render the real control center. All four shortcuts must have usable hit areas
        // inside the open notch.
        a.expand();
        a.activate(Act::Panel, 0.0);
        settle(&mut a);
        let buttons = [Act::Quick(4), Act::PanelView(4), Act::Quick(5), Act::PanelView(3)];
        let volume = a.hit_rect(Act::QSlider(1)).expect("volume slider");
        for button in buttons {
            let [_, y, w, h] = a.hit_rect(button).expect("quick action");
            assert!(y > volume[1] + volume[3] && y + h < a.h.value && w >= 56.0 && h >= 44.0);
        }

        // Every module draws and every one of its controls lands inside the notch.
        for m in MODULES {
            a.set_page(m);
            a.retarget();
            settle(&mut a);
            assert!(crate::ui::draw(&mut a), "{m:?} draws");
            a.gfx.end().expect("frame ends");
            let (pw, ph) = a.page_size(m);
            for (r, act) in &a.hits {
                assert!(r[1] >= 0.0 && r[1] + r[3] <= ph + 1.0 && r[0] >= CX - pw / 2.0 - 1.0 && r[0] + r[2] <= CX + pw / 2.0 + 1.0, "{m:?}: {act:?} at {r:?} is outside the {pw}x{ph} page");
            }
        }

        // A destructive button arms on the first click and acts on the second.
        a.store.shelf = vec!["C:\\x.txt".into()];
        a.activate(Act::ShelfClear, 0.0);
        assert_eq!(a.store.shelf.len(), 1, "first click only arms");
        assert_eq!(a.confirm, Some(Act::ShelfClear));
        a.activate(Act::ShelfClear, 0.0);
        assert!(a.store.shelf.is_empty(), "second click clears");

        // The shelf strip scrolls to show every file (no "+N" dead end), clamped at both ends.
        a.store.shelf = (0..40).map(|i| format!("C:\\f{i}.txt")).collect();
        a.set_page(Page::Shelf);
        a.retarget();
        settle(&mut a);
        assert!(crate::ui::draw(&mut a));
        a.gfx.end().expect("frame ends");
        assert!(a.strip_scroll(10_000.0), "a long shelf scrolls");
        let end = a.shelf_x.target;
        assert!(end > 0.0);
        a.strip_scroll(10_000.0);
        assert_eq!(a.shelf_x.target, end, "clamped at the end");
        settle(&mut a);
        assert!(crate::ui::draw(&mut a));
        a.gfx.end().expect("frame ends");
        assert!(a.hits.iter().any(|(_, act)| *act == Act::ShelfItem(39)), "the last file is reachable");
        a.strip_scroll(-1e6);
        assert_eq!(a.shelf_x.target, 0.0);
        a.store.shelf.clear();

        // A second activity sits inside the closed notch as a chip: the pill (and its click
        // region) widens, a click on the chip opens its page, and it leaves when the notch opens.
        a.collapse();
        a.runs.clear(); // the Packages page started a real WinGet check above
        settle(&mut a);
        a.focus.toggle(&a.store.focus.clone(), now_ms());
        a.retarget();
        settle(&mut a);
        let alone = a.w.target;
        a.stopwatch.toggle(Instant::now());
        a.retarget();
        settle(&mut a);
        assert_eq!(a.chips(), vec![Live::Stopwatch]);
        assert!(a.split[0].value > 0.99, "chip shown");
        assert!((a.w.target - alone - crate::ui::chip_room([1.0, 0.0])).abs() < 0.5, "the pill makes room: {} vs {alone}", a.w.target);
        let x_end = CX + a.w.value / 2.0;
        let cx = crate::ui::chip_center(x_end, crate::ui::chip_room([1.0, 0.0]), 0);
        assert!(((cx * a.scale) as i32) < a.region.2, "the chip is inside the click region");
        assert_eq!(a.chip_at(cx), Some(0));
        assert_eq!(a.chip_at(CX), None);
        a.expand_to = Some(Page::Focus);
        a.expand();
        assert_eq!(a.page, Page::Focus);
        assert!(a.chips().is_empty() && a.split[0].target == 0.0, "chips leave when open");
        a.collapse();
        a.focus.reset();
        a.stopwatch.reset();
        a.expand(); // the media check below draws the open notch

        // Render a frame with all three filled ribbons and the radial brush at the playhead.
        assert!(a.preview_lyrics());
        a.media.as_mut().unwrap().pos_ms = 6500;
        a.media.as_mut().unwrap().can_seek = true;
        a.page = Page::Media;
        a.play_morph.snap(1.0);
        a.retarget();
        settle(&mut a);
        assert!(crate::ui::draw(&mut a));
        a.gfx.end().expect("layered media bar draws");
        assert!(a.hit_rect(Act::Seek).is_some());

        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}
