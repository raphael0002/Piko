//! What the modules do: their actions, the results the OS posts back, page lifecycle (start
//! and stop work when a page opens or closes) and text fields. Drawing lives in `ui/`.

use std::time::{Duration, Instant};

use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;

use super::*;
use crate::runner::{self, Tag};
use crate::theme::ic;

/// How many apps the launcher shows at once (two rows).
pub const LAUNCHER_SLOTS: usize = 14;

/// A link copied to the clipboard (Clipboard → Links filter).
pub fn is_link(s: &str) -> bool {
    let t = s.trim();
    !t.contains(char::is_whitespace) && (t.starts_with("https://") || t.starts_with("http://") || t.starts_with("www."))
}

/// The Screenshots known folder.
fn screenshots_dir() -> Option<std::path::PathBuf> {
    use windows::Win32::UI::Shell::{FOLDERID_Screenshots, SHGetKnownFolderPath, KNOWN_FOLDER_FLAG};
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Screenshots, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let s = p.to_string().unwrap_or_default();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
        (!s.is_empty()).then(|| s.into())
    }
}

fn file_name(p: &str) -> String {
    std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string())
}

impl App {
    // ---------------- page lifecycle ----------------

    /// A page became visible: start what it needs (and only then).
    pub(super) fn page_opened(&mut self, p: Page) {
        match p {
            Page::Notifications if !crate::notify::LIVE.load(std::sync::atomic::Ordering::Relaxed) => crate::notify::refresh(),
            Page::Panel => {
                self.mic_muted = crate::quick::mic_muted();
                self.dark = crate::quick::dark_mode();
                crate::quick::read_radios();
                crate::tray::scan();
                self.panel_view = 0;
                self.wifi_pw = None;
            }
            Page::Meetings => self.mic_muted = crate::quick::mic_muted(),
            Page::Launcher => {
                if self.apps_at.is_none_or(|t| t.elapsed() > Duration::from_secs(600)) {
                    crate::launcher::scan(); // new installs show up; the old list stays meanwhile
                }
                self.request_icons();
            }
            Page::Developer => {
                crate::sysmon::scan_servers();
                unsafe {
                    SetTimer(Some(self.hwnd), T_SERVERS, 3000, None);
                }
            }
            Page::Screenshots => self.load_shots(),
            Page::Packages if self.pkgs.available.is_none() && !self.runs.iter().any(|r| r.tag == Tag::WingetProbe) => {
                self.start_run(Tag::WingetProbe, "WinGet".into(), runner::probe_args(), None);
            }
            _ => {}
        }
        self.sync_sampler();
    }

    /// A page was left (or the notch closed): stop its work.
    pub(super) fn page_closed(&mut self, p: Page) {
        match p {
            Page::Developer => unsafe {
                let _ = KillTimer(Some(self.hwnd), T_SERVERS);
            },
            Page::Notes => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), T_NOTE_SAVE);
                }
                self.store.save(); // nothing typed is ever lost to a page change
            }
            _ => {}
        }
        self.sync_sampler();
    }

    /// The system monitor samples only while someone looks (or the opt-in CPU alert is on).
    pub(super) fn sync_sampler(&mut self) {
        let watching = self.expanded && matches!(self.page, Page::Monitor | Page::Gaming);
        let ms = if watching { 1000 } else if self.store.settings.cpu_alerts { 5000 } else { 0 };
        if ms != self.sampler_ms {
            self.sampler_ms = ms;
            crate::sysmon::set_interval(ms);
        }
    }

    /// Full screen came or went: game mode follows when set to automatic.
    pub(super) fn on_fullscreen(&mut self, fs: bool) {
        if !self.store.settings.game_auto {
            return;
        }
        if fs && !self.game {
            self.set_game(true, true);
        } else if !fs && self.game_auto_on {
            self.set_game(false, false);
        }
    }

    fn set_game(&mut self, on: bool, auto: bool) {
        self.game = on;
        self.game_auto_on = on && auto;
        self.retarget();
    }

    // ---------------- text fields ----------------

    /// Give the keyboard to a field (None = to nobody). The field being left keeps its draft.
    pub fn set_field(&mut self, f: Field) {
        if self.field == f {
            if f != Field::None && !self.edit.focused {
                self.edit.focused = true;
                self.take_keyboard();
            }
            return;
        }
        let old = std::mem::take(&mut self.edit);
        if !matches!(self.field, Field::None | Field::Note | Field::Wifi) {
            self.drafts.insert(self.field, old);
        }
        self.field = f;
        if f == Field::None {
            self.edit = Editor::default();
            return;
        }
        let mut e = if f == Field::Note {
            let text: Vec<char> = self.store.notes.get(self.note_sel).map(|n| n.text.chars().collect()).unwrap_or_default();
            Editor { cursor: text.len(), text, limit: 8000, ..Default::default() }
        } else {
            self.drafts.remove(&f).unwrap_or_default()
        };
        if f == Field::AutoCmd {
            e.limit = 1000;
        }
        e.focused = true;
        e.cursor = e.cursor.min(e.text.len());
        self.edit = e;
        self.take_keyboard();
    }

    /// Typing needs the keyboard: only ever after the user clicked into a field.
    fn take_keyboard(&self) {
        unsafe {
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(Some(self.hwnd));
        }
    }

    /// A field's text, focused or not.
    pub fn text_of(&self, f: Field) -> String {
        if self.field == f { self.edit.string() } else { self.drafts.get(&f).map(Editor::string).unwrap_or_default() }
    }

    /// The text of the focused field changed.
    pub(super) fn field_changed(&mut self) {
        match self.field {
            Field::Note => {
                if self.store.notes.is_empty() {
                    self.store.notes.push(Default::default());
                    self.note_sel = 0;
                }
                if let Some(n) = self.store.notes.get_mut(self.note_sel) {
                    let t = self.edit.string();
                    if n.text != t {
                        n.text = t;
                        n.updated = now_ms();
                        unsafe {
                            SetTimer(Some(self.hwnd), T_NOTE_SAVE, 700, None); // autosave, debounced
                        }
                    }
                }
            }
            Field::ClipSearch => {
                self.scrolls.remove(&Page::Clipboard);
            }
            Field::AppSearch => {
                self.scrolls.remove(&Page::Launcher);
                self.request_icons();
            }
            _ => {}
        }
    }

    /// Enter (or Tab) in a one-line field.
    pub(super) fn field_enter(&mut self, tab: bool) {
        match self.field {
            Field::ClipSearch if !tab => self.activate(Act::Clip(0), 0.0),
            Field::AppSearch if !tab => self.activate(Act::App(0), 0.0),
            Field::PkgSearch if !tab => {
                let q = self.edit.string().trim().to_string();
                if !q.is_empty() {
                    self.pkgs.results.clear();
                    self.start_run(Tag::WingetSearch(q.clone()), format!("Searching “{q}”"), runner::search_args(&q), None);
                }
            }
            Field::AutoName => self.set_field(Field::AutoCmd),
            Field::AutoCmd if tab => self.set_field(Field::AutoName),
            Field::AutoCmd => self.activate(Act::AutoSave, 0.0),
            _ => {}
        }
    }

    // ---------------- clipboard ----------------

    /// Pinned items first, then history; filtered and searched. What the Clipboard page lists.
    pub fn clip_view(&self) -> Vec<(String, bool)> {
        let q = self.text_of(Field::ClipSearch).trim().to_lowercase();
        self.clip_pins
            .iter()
            .map(|c| (c.clone(), true))
            .chain(self.clips.iter().filter(|c| !self.clip_pins.contains(c)).map(|c| (c.clone(), false)))
            .filter(|(c, pinned)| match self.clip_filter {
                1 => *pinned,
                2 => is_link(c),
                _ => true,
            })
            .filter(|(c, _)| q.is_empty() || c.to_lowercase().contains(&q))
            .collect()
    }

    pub fn clip_text(&self, i: usize) -> Option<String> {
        self.clip_view().get(i).map(|c| c.0.clone())
    }

    // ---------------- screenshots ----------------

    pub(super) fn load_shots(&mut self) {
        let Some(dir) = screenshots_dir() else { return };
        let mut v: Vec<(std::time::SystemTime, String)> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                let p = e.path().to_string_lossy().into_owned();
                (m.is_file() && sys::is_image(&p)).then(|| (m.modified().unwrap_or(std::time::UNIX_EPOCH), p))
            })
            .collect();
        v.sort_by_key(|x| std::cmp::Reverse(x.0));
        self.shots = v.into_iter().take(30).map(|x| x.1).collect();
        let missing: Vec<(u64, String)> = self.shots.iter().filter(|p| !self.thumbs.contains_key(&path_key(p))).map(|p| (path_key(p), p.clone())).collect();
        sys::spawn_thumbs(missing);
    }

    /// A new screenshot was saved (Win+PrtScn, Snipping Tool).
    pub(super) fn on_screenshot(&mut self, path: String) {
        self.shots.retain(|p| *p != path);
        self.shots.insert(0, path.clone());
        self.shots.truncate(30);
        sys::spawn_thumb(path_key(&path), path.clone());
        self.strip_home(Page::Screenshots);
        if self.store.settings.screenshot_peek {
            self.peek(PeekKind::Shot(path), 4200);
        }
        self.react(crate::face::Expr::Surprised, 1200);
    }

    // ---------------- launcher ----------------

    /// What the launcher shows: search results, or pinned then most-used apps.
    pub fn launcher_items(&self) -> Vec<&crate::launcher::AppEntry> {
        let q = self.text_of(Field::AppSearch);
        let uses = &self.store.launcher_uses;
        if !q.trim().is_empty() {
            return crate::launcher::search(&self.apps, &q, uses).into_iter().take(LAUNCHER_SLOTS * 3).collect();
        }
        let mut v: Vec<&crate::launcher::AppEntry> = self.store.launcher_pins.iter().filter_map(|id| self.apps.iter().find(|a| a.id == *id)).collect();
        let mut frequent: Vec<&crate::launcher::AppEntry> = self.apps.iter().filter(|a| uses.contains_key(&a.id) && !v.iter().any(|p| p.id == a.id)).collect();
        frequent.sort_by_key(|a| std::cmp::Reverse(uses.get(&a.id).copied().unwrap_or(0)));
        v.extend(frequent);
        v.truncate(LAUNCHER_SLOTS);
        v
    }

    /// Fetch icons for the apps on screen (once each).
    fn request_icons(&mut self) {
        let want: Vec<(u64, String)> = self
            .launcher_items()
            .iter()
            .map(|a| crate::launcher::shell_path(&a.id))
            .map(|p| (path_key(&p), p))
            .filter(|(k, _)| !self.thumbs.contains_key(k) && !self.icon_req.contains(k))
            .collect();
        self.icon_req.extend(want.iter().map(|w| w.0));
        sys::spawn_thumbs(want);
    }

    // ---------------- runs (automations, WinGet) ----------------

    pub(super) fn runs_busy(&self) -> bool {
        !self.runs.is_empty()
    }

    fn start_run(&mut self, tag: Tag, label: String, argv: Vec<String>, dir: Option<std::path::PathBuf>) -> bool {
        self.run_seq += 1;
        let keep = if matches!(tag, Tag::WingetUpdates | Tag::WingetSearch(_)) { 256 * 1024 } else { 8 * 1024 };
        match runner::start(self.run_seq, tag.clone(), argv, dir, keep) {
            Ok(pid) => {
                self.runs.push(Run { id: self.run_seq, tag, label, pid, started: Instant::now() });
                self.retarget();
                self.update_tick();
                true
            }
            Err(e) => {
                match tag {
                    Tag::Automation(i) => {
                        self.auto_last.insert(i, (false, e.clone(), now_ms()));
                    }
                    Tag::WingetProbe => self.pkgs.available = Some(false),
                    _ => self.pkgs.error = Some(e.clone()),
                }
                self.peek(PeekKind::Status(ic::ERROR, Tone::Bad, label, e), 3600);
                false
            }
        }
    }

    /// The page a running program belongs to (its live activity opens there).
    pub fn run_page(&self) -> Page {
        match self.runs.first().map(|r| &r.tag) {
            Some(Tag::Automation(_)) => Page::Automations,
            _ => Page::Packages,
        }
    }

    fn run_finished(&mut self, f: runner::Finished) {
        let run = self.runs.iter().position(|r| r.id == f.id).map(|i| self.runs.remove(i));
        let label = run.as_ref().map(|r| r.label.clone()).unwrap_or_default();
        let ok = f.code == Some(0);
        let line = runner::last_line(&f.output);
        match f.tag {
            Tag::Automation(i) => {
                let detail = match f.code {
                    Some(0) => if line.is_empty() { "Done".to_string() } else { line },
                    Some(c) => format!("Exit code {c}{}", if line.is_empty() { String::new() } else { format!(" · {line}") }),
                    None => "Stopped".to_string(),
                };
                self.auto_last.insert(i, (ok, detail.clone(), now_ms()));
                self.peek(PeekKind::Status(ic::BOLT, if ok { Tone::Good } else { Tone::Bad }, label, detail), 3200);
                if ok {
                    self.react(crate::face::Expr::Happy, 1600);
                }
            }
            Tag::WingetProbe => {
                self.pkgs.available = Some(ok);
                if ok && self.pkgs.updates.is_none() {
                    self.start_run(Tag::WingetUpdates, "Checking for updates".into(), runner::updates_args(), None);
                }
            }
            Tag::WingetUpdates => {
                let rows = runner::parse_table(&f.output);
                // No upgrades prints a message instead of a table (and may exit non-zero).
                if ok || !rows.is_empty() || f.output.contains("No installed package") || f.output.contains("No available upgrade") {
                    self.pkgs.updates = Some(rows);
                    self.pkgs.error = None;
                    self.pkgs.checked_at = now_ms();
                } else {
                    self.pkgs.error = Some(f.code.map(runner::winget_error).unwrap_or_else(|| "Stopped".into()));
                }
            }
            Tag::WingetSearch(_) => {
                self.pkgs.results = runner::parse_table(&f.output);
                self.pkgs.error = (self.pkgs.results.is_empty()).then(|| if ok || f.output.contains("No package found") { "No packages match".into() } else { f.code.map(runner::winget_error).unwrap_or_else(|| "Stopped".into()) });
            }
            Tag::WingetInstall { id, upgrade } => {
                if ok {
                    if let Some(u) = &mut self.pkgs.updates {
                        u.retain(|p| p.id != id);
                    }
                    self.peek(PeekKind::Status(ic::PACKAGE, Tone::Good, label, if upgrade { "Updated".into() } else { "Installed".into() }), 3200);
                } else {
                    let why = f.code.map(runner::winget_error).unwrap_or_else(|| "Stopped".into());
                    self.peek(PeekKind::Status(ic::PACKAGE, Tone::Bad, label, why), 4200);
                }
            }
        }
        self.retarget();
        self.update_tick();
    }

    // ---------------- actions ----------------

    /// Module actions. Returns false for actions `activate` handles itself.
    pub(super) fn activate_module(&mut self, act: Act) -> bool {
        let now = Instant::now();
        match act {
            Act::Tab(Page::More) if self.page == Page::More => {
                let back = Page::from_id(&self.store.last_page).unwrap_or(self.pages()[0]);
                self.set_page(back);
            }
            Act::Session(i) => {
                if let Some((id, _)) = self.media.as_ref().and_then(|m| m.sessions.get(i as usize)).cloned() {
                    media::pick(id);
                }
            }
            // ---- clipboard ----
            Act::ClipPin(i) => {
                if let Some((text, pinned)) = self.clip_view().get(i).cloned() {
                    if pinned {
                        self.clip_pins.retain(|c| *c != text);
                    } else {
                        self.clip_pins.insert(0, text);
                        self.clip_pins.truncate(20);
                    }
                }
            }
            Act::ClipFilter(f) => {
                self.clip_filter = f;
                self.scrolls.remove(&Page::Clipboard);
            }
            Act::ClipSearchFocus => self.set_field(Field::ClipSearch),
            Act::ClipClear => {
                self.clips.clear();
                self.share_sync();
            }
            // ---- focus: timer & stopwatch ----
            Act::FocusMode(m) => self.focus_mode = m.min(2),
            Act::TimerToggle => {
                let secs = if self.store.timer_secs == 0 { 25 * 60 } else { self.store.timer_secs };
                self.timer.toggle(secs as i64 * 1000, now);
                self.schedule();
            }
            Act::TimerReset => {
                self.timer.reset();
                self.schedule();
            }
            Act::TimerPreset(min) => {
                self.store.timer_secs = min as u32 * 60;
                self.store.save();
                if self.timer.active() {
                    self.timer.start(min as i64 * 60_000, now);
                    self.schedule();
                }
            }
            Act::TimerAdj(d) => {
                let base = if self.store.timer_secs == 0 { 25 * 60 } else { self.store.timer_secs } as i64;
                self.store.timer_secs = (base + d as i64 * 60).clamp(60, 24 * 3600) as u32;
                self.store.save();
                // A running timer gains or loses the minute too.
                let delta = d as i64 * 60_000;
                if let Some(e) = self.timer.ends_at {
                    let left = (self.timer.left(now) + delta).max(1000);
                    self.timer.ends_at = Some(now + Duration::from_millis(left as u64));
                    self.timer.total_ms = (self.timer.total_ms + delta).max(left);
                    let _ = e;
                } else if let Some(p) = self.timer.paused_left {
                    self.timer.paused_left = Some((p + delta).max(1000));
                    self.timer.total_ms = (self.timer.total_ms + delta).max(1000);
                }
                self.schedule();
            }
            Act::SwToggle => self.stopwatch.toggle(now),
            Act::SwLap => self.stopwatch.lap(now),
            Act::SwReset => self.stopwatch.reset(),
            // ---- AI ----
            Act::AiAction(n) => self.ai_action(n),
            // ---- control center: sound mixer ----
            Act::MixMute(i) => {
                if let Some(m) = self.mixer.get_mut(i) {
                    m.muted = !m.muted;
                    sys::set_app_volume(m.pid, None, Some(m.muted));
                }
            }
            Act::MixVol(_) => {} // dragged: see `mix_slide`
            // ---- share ----
            Act::ShareTab(t) => {
                self.share_tab = t.min(2);
                self.scrolls.remove(&Page::Share);
            }
            Act::ShareSend => crate::defer(crate::Deferred::PickFiles),
            Act::QsVisible => {
                self.store.settings.qs_visible = !self.store.settings.qs_visible;
                self.store.save();
                self.sync_nearby();
            }
            Act::SmbCopy => self.copy_smb_password(),
            Act::ShortcutsCopy => self.copy_shortcut_setup(),
            Act::SettingsAt(s) => crate::defer(crate::Deferred::OpenSettingsAt(s)),
            // ---- launcher ----
            Act::LauncherSearch => self.set_field(Field::AppSearch),
            Act::App(i) => {
                if let Some(app) = self.launcher_items().get(i).map(|a| (*a).clone()) {
                    if crate::launcher::launch(&app.id) {
                        *self.store.launcher_uses.entry(app.id).or_insert(0) += 1;
                        self.store.save();
                        self.drafts.remove(&Field::AppSearch);
                        self.set_field(Field::None);
                        self.collapse();
                    } else {
                        self.peek(PeekKind::Status(ic::ERROR, Tone::Bad, app.name, "Couldn't open".into()), 3000);
                    }
                }
            }
            Act::AppPin(i) => {
                if let Some(id) = self.launcher_items().get(i).map(|a| a.id.clone()) {
                    if let Some(at) = self.store.launcher_pins.iter().position(|p| *p == id) {
                        self.store.launcher_pins.remove(at);
                    } else {
                        self.store.launcher_pins.push(id);
                    }
                    self.store.save();
                }
            }
            // ---- downloads ----
            Act::DlOpen(i) | Act::DlReveal(i) | Act::DlShelf(i) => {
                if let Some(p) = self.dl.recent.get(i).map(|d| d.path.clone()) {
                    match act {
                        // A program from the internet is shown, never run from here.
                        Act::DlOpen(_) if !crate::share::is_risky_download(&p) => sys::open_path(&p),
                        Act::DlShelf(_) => self.keep_on_shelf(p),
                        _ => sys::reveal(&p),
                    }
                }
            }
            // ---- screenshots ----
            Act::ShotOpen(i) => {
                if let Some(p) = self.shots.get(i) {
                    sys::open_path(p);
                }
            }
            Act::ShotCopy(i) => {
                if let Some(p) = self.shots.get(i).cloned() {
                    let ok = sys::copy_files(self.hwnd, &[p]);
                    self.peek(PeekKind::Copied(if ok { "Screenshot copied".into() } else { "Couldn't copy".into() }, ok), 1800);
                }
            }
            Act::ShotShelf(i) => {
                if let Some(p) = self.shots.get(i).cloned() {
                    self.keep_on_shelf(p);
                }
            }
            Act::ShotDelete(i) => {
                if let Some(p) = self.shots.get(i).cloned() {
                    if sys::recycle(&p) {
                        self.shots.remove(i);
                        self.thumbs.remove(&path_key(&p));
                    }
                }
            }
            Act::Snip => {
                self.collapse();
                crate::quick::snip();
            }
            Act::OpenFolder(k) => {
                let dir = match k {
                    0 => crate::downloads::folder(),
                    1 => screenshots_dir(),
                    _ => Some(crate::smb::inbox()),
                };
                if let Some(d) = dir {
                    sys::open_path(&d.to_string_lossy());
                }
            }
            // ---- notes ----
            Act::NoteSel(i) => {
                self.set_field(Field::None);
                self.note_sel = i.min(self.store.notes.len().saturating_sub(1));
                self.set_field(Field::Note);
            }
            Act::NoteNew => {
                self.set_field(Field::None);
                self.store.notes.insert(0, crate::store::NoteDoc { text: String::new(), updated: now_ms() });
                self.note_sel = 0;
                self.scrolls.remove(&Page::Notes);
                self.set_field(Field::Note);
            }
            Act::NoteEdit => self.set_field(Field::Note),
            Act::NoteCopy => {
                if let Some(n) = self.store.notes.get(self.note_sel) {
                    self.ignore_clip = false;
                    sys::write_clipboard(self.hwnd, &n.text);
                    self.peek(PeekKind::Copied(n.title().chars().take(40).collect(), true), 1800);
                }
            }
            Act::NoteDelete => {
                self.set_field(Field::None);
                if self.note_sel < self.store.notes.len() {
                    self.store.notes.remove(self.note_sel);
                    self.note_sel = self.note_sel.min(self.store.notes.len().saturating_sub(1));
                    self.store.save();
                }
            }
            // ---- developer ----
            Act::ServerOpen(i) => {
                if let Some(s) = self.servers.get(i) {
                    sys::open_path(&format!("http://localhost:{}", s.port));
                    self.collapse();
                }
            }
            Act::ServerStop(i) => {
                if let Some(s) = self.servers.get(i).cloned() {
                    let ok = crate::sysmon::stop(s.pid);
                    self.peek(PeekKind::Status(ic::CODE, if ok { Tone::Good } else { Tone::Bad }, format!("{} · port {}", s.name, s.port), if ok { "Stopped".into() } else { "Windows didn't allow it".into() }), 2600);
                    crate::sysmon::scan_servers();
                }
            }
            // ---- workspaces ----
            Act::WsSave => {
                let apps = crate::launcher::open_apps();
                if apps.is_empty() {
                    self.peek(PeekKind::Status(ic::WORKSPACE, Tone::Bad, "No open apps to save".into(), String::new()), 2400);
                } else {
                    let names: Vec<String> = apps.iter().map(|p| crate::launcher::exe_name(p)).collect();
                    let name = if names.len() > 2 { format!("{}, {} +{}", names[0], names[1], names.len() - 2) } else { names.join(", ") };
                    self.store.workspaces.insert(0, crate::store::Workspace { name: name.clone(), apps });
                    self.store.save();
                    self.peek(PeekKind::Status(ic::WORKSPACE, Tone::Good, name, "Saved".into()), 2400);
                }
            }
            Act::WsLaunch(i) => {
                if let Some(w) = self.store.workspaces.get(i).cloned() {
                    let (started, failed) = crate::launcher::launch_workspace(&w.apps);
                    let (tone, detail) = if failed.is_empty() {
                        (Tone::Good, format!("{started} apps ready"))
                    } else {
                        (Tone::Bad, format!("{started} of {} · couldn't open {}", w.apps.len(), failed.join(", ")))
                    };
                    self.collapse();
                    self.peek(PeekKind::Status(ic::WORKSPACE, tone, w.name, detail), 3600);
                }
            }
            Act::WsDelete(i) => {
                if i < self.store.workspaces.len() {
                    self.store.workspaces.remove(i);
                    self.store.save();
                }
            }
            // ---- automations ----
            Act::AutoNew => {
                self.auto_form = !self.auto_form;
                self.drafts.remove(&Field::AutoName);
                self.drafts.remove(&Field::AutoCmd);
                self.set_field(if self.auto_form { Field::AutoName } else { Field::None });
            }
            Act::AutoField(n) => self.set_field(if n == 0 { Field::AutoName } else { Field::AutoCmd }),
            Act::AutoSave => {
                let name = self.text_of(Field::AutoName).trim().to_string();
                let command = self.text_of(Field::AutoCmd).trim().to_string();
                if runner::split(&command).is_empty() {
                    self.set_field(Field::AutoCmd);
                } else {
                    let name = if name.is_empty() { crate::launcher::exe_name(&runner::split(&command)[0]) } else { name };
                    self.store.automations.push(crate::store::Automation { name, command, dir: String::new() });
                    self.store.save();
                    self.auto_form = false;
                    self.drafts.remove(&Field::AutoName);
                    self.drafts.remove(&Field::AutoCmd);
                    self.set_field(Field::None);
                }
            }
            Act::AutoRun(i) => {
                if let Some(a) = self.store.automations.get(i).cloned() {
                    if !self.runs.iter().any(|r| r.tag == Tag::Automation(i)) {
                        let dir = (!a.dir.is_empty()).then(|| a.dir.clone().into());
                        self.start_run(Tag::Automation(i), a.name, runner::split(&a.command), dir);
                    }
                }
            }
            Act::AutoStop(i) => {
                if let Some(r) = self.runs.iter().find(|r| r.tag == Tag::Automation(i)) {
                    runner::stop(r.pid);
                }
            }
            Act::AutoDelete(i) => {
                if i < self.store.automations.len() && !self.runs.iter().any(|r| r.tag == Tag::Automation(i)) {
                    self.store.automations.remove(i);
                    self.auto_last.clear(); // indexes shifted
                    self.store.save();
                }
            }
            // ---- gaming ----
            Act::GameToggle => {
                let on = !self.game;
                self.set_game(on, false);
            }
            Act::GameAuto => {
                self.store.settings.game_auto = !self.store.settings.game_auto;
                self.store.save();
            }
            // ---- packages ----
            Act::PkgTab(t) => {
                self.pkgs.tab = t.min(1);
                self.pkgs.error = None;
                self.scrolls.remove(&Page::Packages);
                if t == 1 {
                    self.set_field(Field::PkgSearch);
                }
            }
            Act::PkgRefresh => {
                if !self.runs.iter().any(|r| r.tag == Tag::WingetUpdates) {
                    self.pkgs.error = None;
                    self.start_run(Tag::WingetUpdates, "Checking for updates".into(), runner::updates_args(), None);
                }
            }
            Act::PkgSearch => self.set_field(Field::PkgSearch),
            Act::PkgInstall(i) => {
                let upgrade = self.pkgs.tab == 0;
                let row = if upgrade { self.pkgs.updates.as_ref().and_then(|u| u.get(i)) } else { self.pkgs.results.get(i) }.cloned();
                if let Some(p) = row {
                    let busy = self.runs.iter().any(|r| matches!(r.tag, Tag::WingetInstall { .. }));
                    if busy {
                        self.peek(PeekKind::Status(ic::PACKAGE, Tone::Info, p.name, "Waits for the current install".into()), 2400);
                    } else {
                        self.start_run(Tag::WingetInstall { id: p.id.clone(), upgrade }, p.name, runner::install_args(&p.id, upgrade), None);
                    }
                }
            }
            Act::Close if self.auto_form && self.page == Page::Automations => {
                self.auto_form = false;
                self.set_field(Field::None);
            }
            _ => return false,
        }
        true
    }

    fn keep_on_shelf(&mut self, p: String) {
        self.store.shelf.retain(|x| *x != p);
        sys::spawn_thumb(path_key(&p), p.clone());
        self.store.shelf.insert(0, p.clone());
        self.store.shelf.truncate(crate::store::SHELF_MAX);
        self.store.save();
        self.share_sync();
        self.strip_home(Page::Shelf);
        self.peek(PeekKind::Converted(file_name(&p), true), 1800);
    }

    /// Drag on a sound-mixer slider: the app's volume follows (writes throttled to ~25 Hz).
    pub(super) fn mix_slide(&mut self, i: usize, x: f32, force: bool) {
        let Some(r) = self.hit_rect(Act::MixVol(i)) else { return };
        let f = ((x - r[0]) / r[2]).clamp(0.0, 1.0);
        if let Some(m) = self.mixer.get_mut(i) {
            m.volume = f;
            if force || self.mix_at.elapsed() > Duration::from_millis(40) {
                self.mix_at = Instant::now();
                sys::set_app_volume(m.pid, Some(f), None);
            }
        }
        self.dirty = true;
    }

    /// AI action chips: run on the most recent copied text, with the AI the user chose.
    fn ai_action(&mut self, n: u8) {
        let Some(text) = self.clips.first().cloned() else {
            self.ask.answer = "Copy some text first: the actions work on the latest thing you copied.".into();
            (self.ask.err, self.ask.shown, self.ask.math) = (true, 1e9, false);
            self.retarget();
            return;
        };
        let instruction = match n {
            1 => "Summarize the following in a few short bullet points. Keep its language.",
            2 => "Rewrite the following to be clear and concise. Keep its meaning, tone and language. Reply with the rewritten text only.",
            3 => "Explain the following simply, in a short paragraph.",
            _ => "",
        };
        self.ask.action = n;
        if n == 4 {
            self.ask.translate = true;
            self.ask_query(text, None);
        } else {
            self.ask.translate = false;
            let label = ["", "Summarize", "Rewrite", "Explain"][n.min(3) as usize];
            self.ask_query(format!("{instruction}\n\n{text}"), Some(format!("{label} · {}", text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect::<String>())));
        }
    }

    // ---------------- OS results ----------------

    pub(super) fn handle_module_msg(&mut self, msg: u32, _wp: WPARAM, lp: LPARAM) -> bool {
        match msg {
            sys::WM_APP_APPS => {
                self.apps = *unsafe { take::<Vec<crate::launcher::AppEntry>>(lp) };
                self.apps_at = Some(Instant::now());
                self.request_icons();
            }
            sys::WM_APP_SYS => {
                let s = *unsafe { take::<crate::sysmon::Sample>(lp) };
                self.sys_hist.push_back(s);
                while self.sys_hist.len() > 60 {
                    self.sys_hist.pop_front();
                }
                // Opt-in alert with hysteresis: 30 s above 90 %, re-armed once it falls below 70 %.
                if self.store.settings.cpu_alerts {
                    if s.cpu >= 90.0 {
                        let since = *self.cpu_hot_since.get_or_insert_with(Instant::now);
                        if since.elapsed() >= Duration::from_secs(30) && !self.cpu_alerted {
                            self.cpu_alerted = true;
                            self.peek(PeekKind::Status(ic::CPU, Tone::Bad, "CPU busy".into(), "Over 90 % for 30 s".into()), 4000);
                        }
                    } else if s.cpu < 70.0 {
                        self.cpu_hot_since = None;
                        self.cpu_alerted = false;
                    }
                }
            }
            sys::WM_APP_SERVERS => {
                let v = *unsafe { take::<Vec<crate::sysmon::Server>>(lp) };
                if v != self.servers {
                    // Rows are indexed: drop hits from the old list so a click can't hit the wrong server.
                    self.hits.retain(|(_, a)| !matches!(a, Act::ServerOpen(_) | Act::ServerStop(_)));
                    self.servers = v;
                }
            }
            sys::WM_APP_DOWNLOADS => {
                let snap = *unsafe { take::<crate::downloads::Snapshot>(lp) };
                let first = !self.dl_ready;
                self.dl_ready = true;
                for d in &snap.recent {
                    if first || self.dl_seen.contains(&d.path) {
                        continue;
                    }
                    // Finished downloads are the partial files that just became real ones.
                    let name = file_name(&d.path);
                    if self.dl.active.iter().any(|a| a.name.eq_ignore_ascii_case(&name)) && self.store.settings.download_peek {
                        self.peek(PeekKind::Status(ic::DOWNLOAD, Tone::Good, name, "Downloaded".into()), 3200);
                        self.react(crate::face::Expr::Happy, 1600);
                    }
                }
                self.dl_seen.extend(snap.recent.iter().map(|d| d.path.clone()));
                // File icons for the list (shell thumbnails, once each).
                let want: Vec<(u64, String)> = snap.recent.iter().map(|d| (path_key(&d.path), d.path.clone())).filter(|(k, _)| !self.thumbs.contains_key(k) && self.icon_req.insert(*k)).collect();
                sys::spawn_thumbs(want);
                if snap.active.len() != self.dl.active.len() {
                    self.hits.retain(|(_, a)| !matches!(a, Act::DlOpen(_) | Act::DlReveal(_) | Act::DlShelf(_)));
                }
                self.dl = snap;
                self.retarget();
                self.update_tick();
            }
            sys::WM_APP_RUN => {
                let f = *unsafe { take::<runner::Finished>(lp) };
                self.run_finished(f);
            }
            sys::WM_APP_MIXER => {
                self.mixer = *unsafe { take::<Vec<sys::MixerApp>>(lp) };
                self.retarget();
            }
            sys::WM_APP_PICKED => {
                let files = *unsafe { take::<Vec<String>>(lp) };
                self.send_files(files);
            }
            _ => return false,
        }
        self.dirty = true;
        true
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn links() {
        assert!(super::is_link("https://example.com/a?b=c"));
        assert!(super::is_link("  www.example.com "));
        assert!(!super::is_link("see https://example.com"));
        assert!(!super::is_link("hello"));
    }
}
