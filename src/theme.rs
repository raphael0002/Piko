//! Design tokens: the single source for colour, type, spacing, geometry and icons.
//! Every surface (notch, popups, Settings) draws with these, so the system reads as one object.
//! Values are DIPs (scaled by the monitor's DPI at draw time). See docs/DESIGN_SYSTEM.md.

use crate::gfx::{hex, Rgba};

// ---------------- colour ----------------
// The notch is black (its identity: it melts into the screen edge). Content uses white at
// fixed opacities for hierarchy, and Apple's dark-mode system colours for meaning.

pub const BLACK: Rgba = hex(0x000000, 1.0);
pub const WHITE: Rgba = hex(0xFFFFFF, 1.0);
/// Secondary text and idle icons.
pub const DIM: Rgba = hex(0xFFFFFF, 0.6);
/// Tertiary text, placeholders, disabled.
pub const FAINT: Rgba = hex(0xFFFFFF, 0.34);
/// Resting fill of cards and controls.
pub const CARD: Rgba = hex(0xFFFFFF, 0.08);
/// Menus and tooltips drawn over content.
pub const POPOVER: Rgba = hex(0x2C2C2E, 0.98);

pub const BLUE: Rgba = hex(0x0A84FF, 1.0); // system, transfers, primary action
pub const GREEN: Rgba = hex(0x30D158, 1.0); // success, charging, camera in use
pub const ORANGE: Rgba = hex(0xFF9F0A, 1.0); // focus, reminders, microphone in use
pub const RED: Rgba = hex(0xFF453A, 1.0); // errors, destructive
pub const YELLOW: Rgba = hex(0xFFD60A, 1.0); // warnings
pub const CYAN: Rgba = hex(0x64D2FF, 1.0); // translate, network
pub const PURPLE: Rgba = hex(0xBF5AF2, 1.0); // AI
pub const PINK: Rgba = hex(0xFF375F, 1.0); // companion hearts

// ---------------- type (Segoe UI Variable / Segoe UI) ----------------

pub const T_SMALL: f32 = 12.5; // secondary lines, buttons
pub const T_TITLE: f32 = 15.0; // section titles

// ---------------- spacing & geometry ----------------

/// Horizontal content inset inside the open notch.
pub const PAD: f32 = 22.0;
/// Content starts below the tab row.
pub const TOP: f32 = 60.0;
/// Buttons and inputs.
pub const R_CTRL: f32 = 11.0;

// ---------------- icons ----------------
/// Segoe Fluent Icons (Windows 11), falling back to Segoe MDL2 Assets on Windows 10. Every
/// code point here was rendered and checked against its meaning. One family, one stroke weight:
/// no hand-drawn substitutes except the animated play/pause and the battery (it shows a level).
pub mod ic {
    pub const MUSIC: char = '\u{E8D6}';
    pub const LYRICS: char = '\u{E90B}';
    pub const CALENDAR: char = '\u{E787}';
    pub const FOLDER: char = '\u{E8B7}';
    pub const FOLDER_OPEN: char = '\u{E838}';
    pub const TIMER: char = '\u{E916}';
    pub const CLIPBOARD: char = '\u{E77F}';
    pub const TASKS: char = '\u{E9D5}';
    pub const APPS: char = '\u{E8A9}';
    pub const SLIDERS: char = '\u{E9E9}';
    pub const BELL: char = '\u{EA8F}';
    pub const SHARE: char = '\u{E72D}';
    pub const PHONE: char = '\u{E8EA}';
    pub const CPU: char = '\u{E950}';
    pub const DOWNLOAD: char = '\u{E896}';
    pub const UPLOAD: char = '\u{E898}';
    pub const IMAGE: char = '\u{EB9F}';
    pub const VIDEO: char = '\u{E714}';
    pub const NOTE: char = '\u{E70B}';
    pub const CODE: char = '\u{E943}';
    pub const WORKSPACE: char = '\u{E7C4}';
    pub const DOCK: char = '\u{E90E}';
    pub const SPARKLE: char = '\u{F4A5}';
    pub const BOLT: char = '\u{E945}';
    pub const GAME: char = '\u{E7FC}';
    pub const PACKAGE: char = '\u{E7B8}';
    pub const LINK: char = '\u{E71B}';
    pub const WIDGETS: char = '\u{E74C}';
    pub const SETTINGS: char = '\u{E713}';
    pub const MORE: char = '\u{E712}';
    pub const INFO: char = '\u{E946}';
    pub const WARNING: char = '\u{E7BA}';
    pub const ERROR: char = '\u{E783}';
    pub const SHIELD: char = '\u{E7EF}';
    pub const GAUGE: char = '\u{EC4A}';
    pub const TRANSFER: char = '\u{E8CB}';

    pub const VOLUME: char = '\u{E767}';
    /// Volume with 1, 2 or 3 waves (variable symbol: the glyph shows the level).
    pub const VOL_1: char = '\u{E993}';
    pub const VOL_2: char = '\u{E994}';
    pub const VOL_3: char = '\u{E995}';
    /// Smaller sun, for low brightness.
    pub const SUN_LOW: char = '\u{EC8A}';
    pub const MUTE: char = '\u{E74F}';
    pub const SUN: char = '\u{E706}';
    pub const WIFI: char = '\u{E701}';
    pub const BLUETOOTH: char = '\u{E702}';
    pub const MIC: char = '\u{E720}';
    pub const MIC_OFF: char = '\u{EC54}';
    pub const CAMERA: char = '\u{E722}';
    pub const HEADPHONES: char = '\u{E7F6}';
    pub const SPEAKER: char = '\u{E7F5}';
    pub const KEYBOARD: char = '\u{E765}';
    pub const DOC: char = '\u{E7C3}';
    pub const SCISSORS: char = '\u{E8C6}';
    pub const DARK: char = '\u{E793}';
    pub const TRAY: char = '\u{E70E}';

    pub const CLOSE: char = '\u{E711}';
    pub const ADD: char = '\u{E710}';
    pub const REMOVE: char = '\u{E738}';
    pub const CHECK: char = '\u{E73E}';
    pub const REFRESH: char = '\u{E72C}';
    pub const COPY: char = '\u{E8C8}';
    pub const DELETE: char = '\u{E74D}';
    pub const PIN: char = '\u{E718}';
    pub const UNPIN: char = '\u{E77A}';
    pub const OPEN: char = '\u{E8A7}';
    pub const SEARCH: char = '\u{E721}';
    pub const BACK: char = '\u{E76B}';
    pub const FORWARD: char = '\u{E76C}';
    pub const STOP: char = '\u{E71A}';
    pub const FLAG: char = '\u{E7C1}';
    pub const CHEVRON_UP: char = '\u{E70E}';
    pub const CHEVRON_DOWN: char = '\u{E70D}';
    pub const HOME: char = '\u{E80F}';
    pub const BRUSH: char = '\u{E771}';
    pub const MONITOR: char = '\u{E7F4}';
    pub const POWER: char = '\u{E7E8}';
    pub const LOCK: char = '\u{E72E}';
    /// Two stacked windows (title bars).
    pub const WINDOWS: char = '\u{E923}';
    pub const ETHERNET: char = '\u{E839}';
    /// Three lines: the menu bar's page.
    pub const MENU_BAR: char = '\u{E700}';
    pub const WIFI_1: char = '\u{E872}';
    pub const WIFI_2: char = '\u{E873}';
    pub const WIFI_3: char = '\u{E874}';
}

/// The icon for a module (tab bar, More grid, Settings).
pub fn page_icon(p: crate::app::Page) -> char {
    use crate::app::Page::*;
    match p {
        Media => ic::MUSIC,
        Calendar => ic::CALENDAR,
        Shelf => ic::FOLDER,
        Focus => ic::TIMER,
        Clipboard => ic::CLIPBOARD,
        Todo => ic::TASKS,
        Launcher => ic::APPS,
        Panel => ic::SLIDERS,
        Notifications => ic::BELL,
        Share => ic::SHARE,
        Monitor => ic::CPU,
        Downloads => ic::DOWNLOAD,
        Screenshots => ic::IMAGE,
        Meetings => ic::VIDEO,
        Notes => ic::NOTE,
        Developer => ic::CODE,
        Workspaces => ic::WORKSPACE,
        Ask => ic::SPARKLE,
        Gaming => ic::GAME,
        Packages => ic::PACKAGE,
        Widgets => ic::WIDGETS,
        More => ic::MORE,
        Incoming | SendTo | Pair => ic::PHONE,
    }
}

/// Mix two colours (linear, alpha included).
pub fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t, a[3] + (b[3] - a[3]) * t]
}

pub fn with_alpha(c: Rgba, a: f32) -> Rgba {
    [c[0], c[1], c[2], c[3] * a]
}
