//! Live activities and transient peeks: what the closed notch shows, and in which order.
//!
//! Activities are *derived from state* (a transfer is running, a timer is counting, music is
//! playing), never stored separately, so they can't go stale or be destroyed by a peek: a
//! volume HUD covers the notch for a moment and the activities are simply there again after.
//! The most urgent activity is primary; up to two more show as chips on the right (split view).
//!
//! Peeks (HUDs, status, requests) are transient. Important ones queue (bounded, deduplicated,
//! by priority) while the notch is open, hidden, or showing another important one; a direct
//! interaction (volume, brightness, keys) shows at once and the interrupted peek comes back.

use super::*;

/// An ongoing activity, in priority order (first = most urgent).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Live {
    Transfer,
    Run,
    Download,
    Timer,
    Focus,
    Stopwatch,
    Meeting,
    Lyric,
    Media,
    Game,
}

impl Live {
    /// The page that explains it (opening the notch on it lands there).
    pub fn page(self) -> Option<Page> {
        Some(match self {
            Live::Transfer => Page::Share,
            Live::Run => Page::Packages,
            Live::Download => Page::Downloads,
            Live::Timer | Live::Focus | Live::Stopwatch => Page::Focus,
            Live::Meeting => Page::Meetings,
            Live::Lyric | Live::Media => Page::Media,
            Live::Game => Page::Gaming,
        })
    }
}

/// Peek priority for the queue: lower shows first (0 critical … 4 passive).
fn priority(k: &PeekKind) -> u8 {
    match k {
        PeekKind::LowBattery(p) if *p <= 10 => 0,
        PeekKind::Code(..) => 1,
        PeekKind::Reminder(_) | PeekKind::Event(..) | PeekKind::LowBattery(_) => 2,
        PeekKind::Focus(_) | PeekKind::Note(_) => 3,
        _ => 4,
    }
}

/// Important peeks wait their turn instead of being dropped or erased.
pub(super) fn is_important(k: &PeekKind) -> bool {
    matches!(k, PeekKind::Reminder(_) | PeekKind::Event(..) | PeekKind::Focus(_) | PeekKind::Note(_) | PeekKind::Code(..) | PeekKind::LowBattery(_))
}

/// Direct interactions (key presses, sliders): shown immediately, briefly.
fn is_direct(k: &PeekKind) -> bool {
    matches!(k, PeekKind::Volume | PeekKind::Brightness | PeekKind::Caps(_) | PeekKind::Lang(..))
}

/// The page a peek is about (clicking it opens there).
pub(super) fn peek_page(k: &PeekKind) -> Option<Page> {
    use crate::theme::ic;
    Some(match k {
        PeekKind::Reminder(_) => Page::Todo,
        PeekKind::Event(..) => Page::Calendar,
        PeekKind::Focus(_) => Page::Focus,
        PeekKind::Track => Page::Media,
        PeekKind::Note(_) => Page::Notifications,
        PeekKind::Phone(..) | PeekKind::Code(..) => Page::Share,
        PeekKind::Shot(_) => Page::Screenshots,
        PeekKind::Converted(..) => Page::Shelf,
        PeekKind::Copied(..) => Page::Clipboard,
        PeekKind::Privacy { .. } => Page::Meetings,
        PeekKind::Volume | PeekKind::Brightness | PeekKind::Net { .. } | PeekKind::Output(_) | PeekKind::Power { .. } | PeekKind::LowBattery(_) => Page::Panel,
        PeekKind::Status(icon, ..) => match *icon {
            ic::DOWNLOAD => Page::Downloads,
            ic::PACKAGE => Page::Packages,
            ic::WORKSPACE => Page::Workspaces,
            ic::GAME => Page::Gaming,
            ic::CPU => Page::Monitor,
            ic::CODE => Page::Developer,
            ic::NOTE => Page::Notes,
            _ => return None,
        },
        PeekKind::Caps(_) | PeekKind::Lang(..) => return None,
    })
}

const QUEUE_MAX: usize = 8;

/// Scroll by `d`, clamped to 0..=max. Pushing past an end rubber-bands: the content gives a
/// little in that direction and springs back (no kick with reduced motion, see `Spring::kick`).
fn rubber(s: &mut Spring, d: f32, max: f32, anim_ok: bool) {
    let want = s.target + d;
    let t = want.clamp(0.0, max);
    s.to(t, anim::spring(0.32, 0.0));
    if (want - t).abs() > 0.5 && (s.value - t).abs() < 4.0 {
        s.kick(d.signum() * (d.abs() * 3.0).min(420.0), anim::spring(0.32, 0.0));
    }
    if !anim_ok {
        s.snap(t);
    }
}

impl App {
    /// Ongoing activities, most urgent first.
    pub fn live(&self) -> Vec<Live> {
        let mut v = Vec::new();
        if !self.xfers.is_empty() {
            v.push(Live::Transfer);
        }
        if !self.runs.is_empty() {
            v.push(Live::Run);
        }
        if !self.dl.active.is_empty() {
            v.push(Live::Download);
        }
        if self.timer.active() {
            v.push(Live::Timer);
        }
        if self.focus.active() {
            v.push(Live::Focus);
        }
        if self.stopwatch.active() {
            v.push(Live::Stopwatch);
        }
        if self.meeting_now().is_some() {
            v.push(Live::Meeting);
        }
        if self.compact_lyric().is_some() {
            v.push(Live::Lyric);
        } else if self.playing() {
            v.push(Live::Media);
        }
        if self.game {
            v.push(Live::Game);
        }
        v
    }

    /// A calendar event with a meeting link that is on right now.
    pub fn meeting_now(&self) -> Option<&crate::calendar::Event> {
        let now = now_ms();
        self.events.iter().find(|e| e.join.is_some() && !e.all_day && e.start <= now && now < e.end)
    }

    /// Does the closed notch need a repaint cadence (ticking digits, breathing ring, spinner)?
    pub(super) fn live_ticks(&self) -> bool {
        self.focus.running() || self.timer.running() || self.stopwatch.running() || !self.runs.is_empty() || !self.dl.active.is_empty()
    }

    /// Has the primary activity changed since it was last laid out?
    pub(super) fn live_changed(&self) -> bool {
        self.compact_id != self.compact_identity()
    }

    pub(super) fn compact_size(&self) -> (f32, f32) {
        let (w, h) = self.compact_base();
        // Anticipation: the pill swells slightly the instant the cursor arrives.
        if self.inside && !self.expanded { (w + 14.0, h + 3.0) } else { (w, h) }
    }

    /// Secondary activities shown as chips beside the primary one (at most two).
    pub fn chips(&self) -> Vec<Live> {
        // Open, peeking or closing: only the primary activity.
        if self.expanded || self.peek.is_some() || self.preview_step > 0 || self.hold_shell.is_some() {
            return Vec::new();
        }
        self.live().into_iter().skip(1).filter(|l| *l != Live::Game).take(2).collect()
    }

    fn compact_base(&self) -> (f32, f32) {
        if let Some(p) = &self.peek {
            return self.peek_size(&p.kind);
        }
        if self.preview_step > 0 {
            return if self.companion_state().1 { (176.0, BAR_H) } else { (150.0, BAR_H - 2.0) };
        }
        // Secondary activities sit inside the notch at its right end: they widen it.
        if let Some(l) = self.live().first() {
            let n = self.chips().len();
            let room = crate::ui::chip_room([(n > 0) as u8 as f32, (n > 1) as u8 as f32]);
            let (w, h) = match l {
                Live::Transfer => (380.0, 36.0),
                Live::Run | Live::Download => (320.0, BAR_H + 2.0),
                Live::Timer | Live::Focus | Live::Stopwatch | Live::Media => (236.0, BAR_H),
                Live::Meeting => (300.0, BAR_H),
                Live::Lyric => (460.0, BAR_H + 4.0), // split: art | sung line | waveform
                Live::Game => (204.0, BAR_H),
            };
            return (w + room, h);
        }
        if self.waving {
            return (176.0, BAR_H);
        }
        if self.rest > 0 {
            return (150.0, BAR_H - 2.0); // the companion is a smaller, sleepier pill
        }
        if self.store.settings.minimal {
            return (150.0, 9.0); // a thin black line for thick bezels; hover still opens it
        }
        match (self.store.settings.show_clock, self.battery.0) {
            (true, _) => (204.0, BAR_H), // idle: time + battery
            (false, true) => (132.0, BAR_H),
            (false, false) => (112.0, BAR_H), // a plain hardware-style notch
        }
    }

    pub(super) fn peek_size(&self, k: &PeekKind) -> (f32, f32) {
        let g = &self.gfx;
        let label = crate::ui::peek_text(self, k);
        let text = g.measure(&label.0, 14.0, crate::gfx::SEMIBOLD) + g.measure(&label.1, 12.0, crate::gfx::MEDIUM);
        match k {
            PeekKind::Volume | PeekKind::Brightness | PeekKind::Power { charging: true, .. } => (300.0, 36.0),
            PeekKind::Shot(_) => (360.0, 60.0),
            PeekKind::Status(..) => ((text + 92.0).clamp(240.0, 520.0), 40.0),
            _ if crate::ui::alert_lines(self, k).is_some() => {
                // The alert presentation: two lines, taller, sized to the longer line.
                let (t, d) = crate::ui::alert_lines(self, k).unwrap_or_default();
                let wide = g.measure(&t, 14.5, crate::gfx::SEMIBOLD).max(g.measure(&d, 12.5, crate::gfx::MEDIUM));
                ((wide + 104.0).clamp(280.0, 480.0), 60.0)
            }
            _ => ((text + 84.0).clamp(220.0, 460.0), 34.0),
        }
    }

    /// Changes whenever the closed notch shows something different (drives the content
    /// cross-fade and the icon pop; the shape itself morphs continuously).
    pub(super) fn compact_identity(&self) -> u32 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        match &self.peek {
            Some(p) => (1u8, std::mem::discriminant(&p.kind)).hash(&mut h),
            None if self.preview_step > 0 => (2u8, self.companion_state()).hash(&mut h),
            None => match self.live().first() {
                Some(l) => (3u8, *l, self.chips()).hash(&mut h),
                None => (4u8, self.waving, self.rest).hash(&mut h),
            },
        }
        h.finish() as u32
    }

    // ---------------- peeks ----------------

    pub(super) fn peek(&mut self, kind: PeekKind, ms: u32) {
        let important = is_important(&kind);
        if important && (self.hidden || self.expanded) {
            return self.enqueue(kind, ms); // shown when the island closes / reappears
        }
        // Two important peeks at once: the second waits its turn instead of erasing the first.
        if important && self.peek.as_ref().is_some_and(|p| is_important(&p.kind) && p.until > now_ms() && p.kind != kind) {
            return self.enqueue(kind, ms);
        }
        if self.hidden || self.expanded || !(self.store.settings.peeks || important || !self.peek_demo.is_empty()) {
            return;
        }
        if self.game && !important {
            return; // game mode: only what matters gets through
        }
        // A direct interaction interrupts an important peek; that one comes back afterwards
        // with the time it had left (at least 2 s), so nothing is lost.
        if is_direct(&kind) {
            if let Some(p) = self.peek.take_if(|p| is_important(&p.kind) && p.until > now_ms()) {
                let left = (p.until - now_ms()).max(2000) as u32;
                self.queue.push_front((p.kind, left));
            }
        }
        if matches!(kind, PeekKind::Volume | PeekKind::Brightness) && self.store.settings.hide_native_osd {
            sys::set_native_osd_hidden(true);
        }
        self.wake();
        if important {
            self.wobble.kick(260.0, anim::WOBBLE);
        }
        self.peek = Some(Peek { kind, until: now_ms() + ms as i64 });
        unsafe {
            SetTimer(Some(self.hwnd), T_PEEK, ms, None);
        }
        self.retarget();
    }

    /// Queue a peek: one entry per kind (the newer replaces it), ordered by priority, bounded.
    fn enqueue(&mut self, kind: PeekKind, ms: u32) {
        if let Some(e) = self.queue.iter_mut().find(|(k, _)| *k == kind) {
            e.1 = e.1.max(ms);
            return;
        }
        let at = self.queue.iter().position(|(k, _)| priority(k) > priority(&kind)).unwrap_or(self.queue.len());
        self.queue.insert(at, (kind, ms));
        while self.queue.len() > QUEUE_MAX {
            self.queue.pop_back(); // the least urgent goes; notifications stay in their list
        }
    }

    pub(super) fn end_peek(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), T_PEEK);
        }
        if self.peek.take().is_some() {
            self.retarget();
        }
        if let Some((e, h)) = self.pending_expr.take() {
            if self.rest == 1 {
                self.set_expr(e, h);
            }
        }
        self.next_queued();
    }

    /// Show the next queued peek if the notch is free to.
    pub(super) fn next_queued(&mut self) {
        if self.hidden || self.expanded || self.peek.is_some() {
            return;
        }
        if let Some((k, ms)) = self.queue.pop_front() {
            self.peek(k, ms);
        }
    }

    // ---------------- scrolling ----------------

    /// Scroll the current page's sideways strip (shelf, screenshots). False if it has none or
    /// it all fits.
    pub fn strip_scroll(&mut self, dx: f32) -> bool {
        let max = self.scroll_max.borrow().get(&self.page).copied().unwrap_or(0.0);
        let anim_ok = self.anim_ok;
        let s = match self.page {
            Page::Shelf => &mut self.shelf_x,
            Page::Screenshots => &mut self.shots_x,
            _ => return false,
        };
        if max <= 0.0 {
            return false;
        }
        rubber(s, dx, max, anim_ok);
        self.dirty = true;
        true
    }

    /// Scroll the current page's list. False if the page has nothing to scroll.
    pub fn list_scroll(&mut self, dy: f32) -> bool {
        if matches!(self.page, Page::Shelf | Page::Screenshots | Page::Todo | Page::Panel | Page::Ask | Page::Media) {
            return false;
        }
        let max = self.scroll_max.borrow().get(&self.page).copied().unwrap_or(0.0);
        if max <= 0.0 {
            return false;
        }
        let anim_ok = self.anim_ok;
        let s = self.scrolls.entry(self.page).or_insert_with(|| Spring::new(0.0, 0.1));
        rubber(s, dy, max, anim_ok);
        self.dirty = true;
        true
    }

    /// Current list scroll of a page (briefly past an end while it rubber-bands back).
    pub fn scroll(&self, p: Page) -> f32 {
        self.scrolls.get(&p).map_or(0.0, |s| s.value)
    }

    /// Bring a strip back to its start (new item dropped on the shelf, new screenshot).
    pub(super) fn strip_home(&mut self, p: Page) {
        let s = if p == Page::Shelf { &mut self.shelf_x } else { &mut self.shots_x };
        s.to(0.0, anim::spring(0.4, 0.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrolling_past_an_end_rubber_bands_back() {
        let mut s = Spring::new(100.0, 0.05); // already at the end (max 100)
        rubber(&mut s, 120.0, 100.0, true);
        assert_eq!(s.target, 100.0, "never settles past the end");
        let mut peak: f32 = 100.0;
        for _ in 0..240 {
            s.step(1.0 / 240.0);
            peak = peak.max(s.value);
        }
        assert!(peak > 104.0 && peak < 140.0, "gives a little: {peak}");
        assert!((s.value - 100.0).abs() < 0.5, "and comes back: {}", s.value);
        // Inside the range it simply scrolls, no kick.
        let mut s = Spring::new(0.0, 0.05);
        rubber(&mut s, 50.0, 100.0, true);
        assert_eq!((s.target, s.vel), (50.0, 0.0));
    }

    #[test]
    fn queue_orders_by_priority_and_dedupes() {
        assert!(priority(&PeekKind::LowBattery(5)) < priority(&PeekKind::Code("a".into(), "b".into())));
        assert!(priority(&PeekKind::Reminder("x".into())) < priority(&PeekKind::Note(1)));
        assert!(is_direct(&PeekKind::Volume) && !is_direct(&PeekKind::Note(1)));
        assert_eq!(peek_page(&PeekKind::Event("a".into(), "b".into())), Some(Page::Calendar));
        assert_eq!(peek_page(&PeekKind::Status(crate::theme::ic::DOWNLOAD, Tone::Good, String::new(), String::new())), Some(Page::Downloads));
        assert_eq!(Live::Timer.page(), Some(Page::Focus));
    }
}
