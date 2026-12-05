//! Focus: Pomodoro rounds, a countdown timer and a stopwatch. All three run on their own and
//! keep running (as live activities) whatever else the notch shows.

use super::super::*;
use crate::store::{hmmss, stopwatch_text};

impl Ui<'_> {
    pub(in crate::ui) fn focus(&mut self, l: f32, w: f32) {
        let x = l + PAD;
        let a = self.a;
        let seg = [("Focus", Act::FocusMode(0)), ("Timer", Act::FocusMode(1)), ("Stopwatch", Act::FocusMode(2))];
        let sw = ["Focus", "Timer", "Stopwatch"].iter().map(|s| self.g.measure(s, 12.0, SEMIBOLD) + 22.0).sum::<f32>() + 4.0;
        self.segmented(l + w - PAD - sw, TOP - 9.0, &seg, a.focus_mode as usize);
        match a.focus_mode {
            1 => self.timer(x),
            2 => self.stopwatch(x, l + w - PAD),
            _ => self.pomodoro(x),
        }
    }

    /// The big ring every mode shares: track, progress and the time inside.
    #[allow(clippy::too_many_arguments)]
    fn dial(&self, cx: f32, cy: f32, r: f32, frac: f32, col: Rgba, key: &'static str, text: &str, caption: &str) {
        let (a, g) = (self.a, self.g);
        g.stroke_circle(cx, cy, r, 9.0, hex(0xFFFFFF, 0.1));
        g.arc(cx, cy, r, 9.0, frac, col);
        let size = if text.len() > 5 { 22.0 } else { 26.0 };
        roll_text(a, g, key, text, cx - r, cy - 19.0, r * 2.0, 32.0, size, SEMIBOLD, Align::Center, WHITE);
        g.text(caption, cx - r, cy + 12.0, r * 2.0, 18.0, 12.0, MEDIUM, Align::Center, DIM);
    }

    fn pomodoro(&mut self, x: f32) {
        let (a, g) = (self.a, self.g);
        let now = now_ms();
        let f = &a.focus;
        let cfg = a.store.focus;
        let col = if matches!(f.phase, Phase::Short | Phase::Long) { GREEN } else { ORANGE };
        let left = if f.active() { f.left(now) } else { cfg.focus_min as i64 * 60_000 };
        let state = if f.running() { "remaining" } else if f.active() { "paused" } else { "ready" };
        self.dial(x + 58.0, TOP + 74.0, 56.0, f.progress(now), col, "timer", &mmss(left), state);
        let tx = x + 140.0;
        let title = match f.phase {
            Phase::Ready => "Focus",
            Phase::Focus => "Focusing",
            Phase::Short => "Short break",
            Phase::Long => "Long break",
        };
        g.text(title, tx, TOP + 14.0, 260.0, 28.0, 20.0, SEMIBOLD, Align::Left, WHITE);
        g.text(&format!("Round {} of {} · {} min focus, {} min break", f.round.min(cfg.rounds), cfg.rounds, cfg.focus_min, cfg.short_min), tx, TOP + 42.0, 360.0, 20.0, 13.0, REGULAR, Align::Left, DIM);
        for i in 0..cfg.rounds {
            let done = i + 1 < f.round || (i + 1 == f.round && matches!(f.phase, Phase::Short | Phase::Long));
            let cur = i + 1 == f.round && f.phase == Phase::Focus;
            let (dx, dy) = (tx + 6.0 + i as f32 * 20.0, TOP + 76.0);
            if done {
                g.circle(dx, dy, 5.5, col);
            } else if cur {
                g.stroke_circle(dx, dy, 5.0, 1.6, col);
                g.arc(dx, dy, 5.0, 10.0, f.progress(now), col);
            } else {
                g.circle(dx, dy, 5.5, hex(0xFFFFFF, 0.16));
            }
        }
        let label = if !f.active() { "Start" } else if f.running() { "Pause" } else { "Resume" };
        self.pill([tx, TOP + 98.0, 124.0, 38.0], label, Act::FocusToggle, col, BLACK);
        if f.active() {
            self.round_button(tx + 160.0, TOP + 117.0, 18.0, Act::FocusSkip, |g| skip_glyph(g, tx + 160.0, TOP + 117.0, 18.0, 1.0, DIM));
        }
        self.round_button(tx + 204.0, TOP + 117.0, 18.0, Act::FocusReset, |g| g.icon(ic::REFRESH, tx + 204.0, TOP + 117.0, 15.0, DIM));
        g.text("Lengths in Settings → Focus", tx, TOP + 146.0, 300.0, 18.0, 11.5, MEDIUM, Align::Left, FAINT);
    }

    fn timer(&mut self, x: f32) {
        let (a, g) = (self.a, self.g);
        let now = std::time::Instant::now();
        let t = &a.timer;
        let secs = if a.store.timer_secs == 0 { 25 * 60 } else { a.store.timer_secs };
        let left = if t.active() { t.left(now) } else { secs as i64 * 1000 };
        let frac = if t.active() { t.progress(now) } else { 0.0 };
        let state = if t.running() { "remaining" } else if t.active() { "paused" } else { "ready" };
        self.dial(x + 58.0, TOP + 74.0, 56.0, frac, YELLOW, "ftimer", &hmmss(left), state);
        let tx = x + 140.0;
        g.text("Timer", tx, TOP + 14.0, 260.0, 28.0, 20.0, SEMIBOLD, Align::Left, WHITE);
        // − length +   and presets.
        let (mx, my) = (tx + 14.0, TOP + 64.0);
        self.round_button(mx, my, 15.0, Act::TimerAdj(-1), |g| g.icon(ic::REMOVE, mx, my, 12.0, WHITE));
        g.text(&format!("{} min", secs / 60), mx + 18.0, my - 14.0, 70.0, 28.0, 14.0, SEMIBOLD, Align::Center, WHITE);
        self.round_button(mx + 106.0, my, 15.0, Act::TimerAdj(1), |g| g.icon(ic::ADD, mx + 106.0, my, 12.0, WHITE));
        let mut px = mx + 132.0;
        for m in [5u16, 10, 15, 25, 45, 60] {
            let on = secs == m as u32 * 60;
            let label = format!("{m}");
            let act = Act::TimerPreset(m);
            let hv = a.hov(act);
            let bw = 34.0;
            g.fill_rrect(px, my - 13.0, bw, 26.0, 13.0, if on { with_alpha(YELLOW, 0.28) } else { hex(0xFFFFFF, 0.06 + 0.08 * hv) });
            g.text(&label, px, my - 13.0, bw, 26.0, 12.0, SEMIBOLD, Align::Center, if on { YELLOW } else { mix(DIM, WHITE, hv) });
            self.hit([px, my - 13.0, bw, 26.0], act);
            px += bw + 5.0;
        }
        let label = if !t.active() { "Start" } else if t.running() { "Pause" } else { "Resume" };
        self.pill([tx, TOP + 98.0, 124.0, 38.0], label, Act::TimerToggle, YELLOW, BLACK);
        if t.active() {
            self.round_button(tx + 160.0, TOP + 117.0, 18.0, Act::TimerReset, |g| g.icon(ic::REFRESH, tx + 160.0, TOP + 117.0, 15.0, DIM));
        }
        g.text("Keeps counting when the notch closes, and taps you at zero", tx, TOP + 146.0, 380.0, 18.0, 11.5, MEDIUM, Align::Left, FAINT);
    }

    fn stopwatch(&mut self, x: f32, right: f32) {
        let (a, g) = (self.a, self.g);
        let now = std::time::Instant::now();
        let s = &a.stopwatch;
        let e = s.elapsed(now);
        // A second hand on the ring: one lap of the ring per minute.
        let frac = (e % 60_000) as f32 / 60_000.0;
        let state = if s.running() { "running" } else if s.active() { "stopped" } else { "ready" };
        self.dial(x + 58.0, TOP + 74.0, 56.0, if s.active() { frac.max(0.001) } else { 0.0 }, CYAN, "sw", &stopwatch_text(e), state);
        let tx = x + 140.0;
        g.text("Stopwatch", tx, TOP + 14.0, 260.0, 28.0, 20.0, SEMIBOLD, Align::Left, WHITE);
        g.text(if s.laps.is_empty() { "Laps appear here" } else { "Laps" }, tx, TOP + 42.0, 200.0, 20.0, 13.0, REGULAR, Align::Left, DIM);
        let label = if s.running() { "Stop" } else if s.active() { "Resume" } else { "Start" };
        self.pill([tx, TOP + 98.0, 124.0, 38.0], label, Act::SwToggle, CYAN, BLACK);
        if s.running() {
            self.button(tx + 136.0, TOP + 104.0, "Lap", Some(ic::FLAG), Act::SwLap, Style::Plain);
        } else if s.active() {
            self.button(tx + 136.0, TOP + 104.0, "Reset", Some(ic::REFRESH), Act::SwReset, Style::Plain);
        }
        // Laps: newest first, with the split since the previous one.
        let lx = tx + 250.0;
        let lw = right - lx;
        for (row, i) in (0..s.laps.len()).rev().take(4).enumerate() {
            let split = s.laps[i] - if i > 0 { s.laps[i - 1] } else { 0 };
            let y = TOP + 40.0 + row as f32 * 22.0;
            g.text(&format!("Lap {}", i + 1), lx, y, lw, 20.0, 12.5, MEDIUM, Align::Left, DIM);
            g.text(&stopwatch_text(split), lx, y, lw, 20.0, 12.5, SEMIBOLD, Align::Right, WHITE);
        }
    }
}
