//! More (every module in one grid, so nothing is ever more than two clicks away) and Widgets.

use super::super::*;
use crate::store::DAY_MS;

fn offset_text(mins: i64) -> String {
    if mins == 0 {
        return "Same time".into();
    }
    let sign = if mins > 0 { "+" } else { "−" };
    let (h, m) = (mins.abs() / 60, mins.abs() % 60);
    match (h, m) {
        (0, m) => format!("{sign}{m} min"),
        (h, 0) => format!("{sign}{h} h"),
        (h, m) => format!("{sign}{h} h {m} min"),
    }
}



/// "3 h 10 min left" from Windows' estimate, when it has one.
fn battery_left() -> Option<String> {
    let mut s = windows::Win32::System::Power::SYSTEM_POWER_STATUS::default();
    unsafe { windows::Win32::System::Power::GetSystemPowerStatus(&mut s).ok()? };
    let secs = s.BatteryLifeTime;
    (secs != u32::MAX && secs > 0).then(|| format!("{} h {} min left", secs / 3600, secs / 60 % 60))
}

impl Ui<'_> {
    pub(in crate::ui) fn more(&mut self, l: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let x = l + PAD;
        let cw = w - PAD * 2.0;
        self.title(x, "All modules", "pin favourites to the tab bar in Settings → Modules");
        let per = 8usize;
        let (cell_w, cell_h) = (cw / per as f32, 70.0);
        let y0 = TOP + 26.0;
        let tabs = a.pages();
        // Every module + Settings.
        let n = MODULES.len() + 1;
        let rows = n.div_ceil(per);
        let vh = h - y0 - 10.0;
        let off = self.scroll(Page::More, vh, rows as f32 * cell_h);
        self.push_clip([x - 4.0, y0, cw + 8.0, vh]);
        for i in 0..n {
            let (col, row) = ((i % per) as f32, (i / per) as f32);
            let cx = x + col * cell_w;
            let cy = y0 + row * cell_h - off;
            let (glyph, label, act, pinned) = match MODULES.get(i) {
                Some(p) => (theme::page_icon(*p), p.label(), Act::Tab(*p), tabs.contains(p)),
                None => (ic::SETTINGS, "Settings", Act::OpenSettings, false),
            };
            let (hv, pr) = self.fb(act);
            scaled(g, 1.0 - 0.06 * pr, cx + cell_w / 2.0, cy + cell_h / 2.0, || {
                g.fill_rrect(cx + 3.0, cy + 3.0, cell_w - 6.0, cell_h - 6.0, 14.0, hex(0xFFFFFF, 0.04 + 0.08 * hv));
                g.icon(glyph, cx + cell_w / 2.0, cy + 26.0, 17.0, mix(DIM, WHITE, 0.4 + 0.6 * hv));
                g.text(label, cx + 4.0, cy + 40.0, cell_w - 8.0, 20.0, 11.0, MEDIUM, Align::Center, WHITE);
                if pinned {
                    g.circle(cx + cell_w - 14.0, cy + 13.0, 2.6, BLUE);
                }
            });
            self.hit([cx + 3.0, cy + 3.0, cell_w - 6.0, cell_h - 6.0], act);
        }
        self.pop_clip();
    }

    pub(in crate::ui) fn widgets(&mut self, l: f32, w: f32) {
        let a = self.a;
        let cw = (w - PAD * 2.0 - 14.0) / 2.0;
        for (i, kind) in a.store.widgets.slots.iter().enumerate() {
            let x = l + PAD + i as f32 * (cw + 14.0);
            self.widget(*kind, x, TOP - 6.0, cw, 150.0);
        }
    }

    fn widget(&mut self, kind: crate::store::Widget, x: f32, y: f32, w: f32, h: f32) {
        use crate::store::Widget;
        let (a, g) = (self.a, self.g);
        let now = now_ms();
        let tap = match kind {
            Widget::Focus => Some(Act::FocusToggle),
            _ => None,
        };
        let (hv, pr) = tap.map(|t| self.fb(t)).unwrap_or((0.0, 0.0));
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        let old = g.push_xf(1.0 - 0.04 * pr, cx, cy, 0.0, 0.0);
        g.fill_rrect(x, y, w, h, 22.0, hex(0xFFFFFF, 0.07 + 0.04 * hv));
        g.text(kind.label(), x + 18.0, y + 12.0, w - 36.0, 18.0, 12.0, SEMIBOLD, Align::Left, DIM);
        match kind {
            Widget::Week | Widget::NextPrayer | Widget::Water | Widget::Weather => {
                let today = local_at(now);
                let monday = now - ((today.dow as i64 + 6) % 7) * DAY_MS;
                const L: [&str; 7] = ["M", "T", "W", "T", "F", "S", "S"];
                let step = (w - 36.0) / 7.0;
                for d in 0..7 {
                    let dl = local_at(monday + d * DAY_MS);
                    let dx = x + 18.0 + d as f32 * step;
                    let it = dl.key() == today.key();
                    g.text(L[d as usize], dx, y + 44.0, step, 16.0, 11.0, MEDIUM, Align::Center, DIM);
                    if it {
                        g.circle(dx + step / 2.0, y + 82.0, 14.0, ORANGE);
                    }
                    g.text(&dl.day.to_string(), dx, y + 72.0, step, 20.0, 14.0, if it { BOLD } else { MEDIUM }, Align::Center, if it { BLACK } else { WHITE });
                }
                let open = a.store.todos.iter().filter(|t| !t.done).count();
                g.text(&if open == 0 { "No open tasks".to_string() } else { format!("{open} open task{}", if open == 1 { "" } else { "s" }) }, x + 18.0, y + h - 32.0, w - 36.0, 18.0, 12.5, MEDIUM, Align::Left, DIM);
            }
            Widget::Focus => {
                let f = &a.focus;
                let col = if matches!(f.phase, Phase::Short | Phase::Long) { GREEN } else { ORANGE };
                let (rx, ry) = (x + 56.0, y + 86.0);
                g.stroke_circle(rx, ry, 34.0, 7.0, hex(0xFFFFFF, 0.1));
                g.arc(rx, ry, 34.0, 7.0, f.progress(now), col);
                let left = if f.active() { f.left(now) } else { a.store.focus.focus_min as i64 * 60_000 };
                roll_text(a, g, "wtimer", &mmss(left), x + 104.0, y + 58.0, w - 120.0, 30.0, 24.0, BOLD, Align::Left, WHITE);
                let st = if f.running() { "Focusing · tap to pause" } else if f.active() { "Paused · tap to resume" } else { "Tap to start" };
                g.text(st, x + 104.0, y + 90.0, w - 120.0, 20.0, 12.5, MEDIUM, Align::Left, DIM);
            }
            Widget::WorldClock => {
                let wc = &a.store.widgets;
                let off = crate::sys::zone_offset_min(&wc.clock_tz, now).unwrap_or(wc.clock_offset_min) as i64;
                let t = (now / 60_000 + off).rem_euclid(1440);
                let (hh, mm) = (t / 60, t % 60);
                let (rx, ry, r) = (x + 56.0, y + 86.0, 34.0);
                g.stroke_circle(rx, ry, r, 2.0, hex(0xFFFFFF, 0.3));
                for k in 0..12 {
                    let ang = k as f32 / 12.0 * std::f32::consts::TAU;
                    g.circle(rx + (r - 5.0) * ang.sin(), ry - (r - 5.0) * ang.cos(), 1.2, FAINT);
                }
                let ha = ((hh % 12) as f32 + mm as f32 / 60.0) / 12.0 * std::f32::consts::TAU;
                let ma = mm as f32 / 60.0 * std::f32::consts::TAU;
                g.line(rx, ry, rx + 18.0 * ha.sin(), ry - 18.0 * ha.cos(), 3.0, WHITE);
                g.line(rx, ry, rx + 26.0 * ma.sin(), ry - 26.0 * ma.cos(), 2.0, ORANGE);
                g.circle(rx, ry, 2.6, ORANGE);
                g.text(&a.store.widgets.clock_city, x + 104.0, y + 46.0, w - 120.0, 22.0, 15.0, SEMIBOLD, Align::Left, WHITE);
                roll_text(a, g, "wclock", &format!("{hh:02}:{mm:02}"), x + 104.0, y + 70.0, w - 120.0, 30.0, 24.0, BOLD, Align::Left, WHITE);
                let diff = ((off as f64 / 60.0 - crate::store::tz_hours(now)) * 60.0).round() as i64;
                let d = offset_text(diff);
                g.text(&d, x + 104.0, y + 102.0, w - 120.0, 18.0, 12.5, MEDIUM, Align::Left, DIM);
            }
            Widget::Battery => {
                let (has, pct, ac) = a.battery;
                if !has {
                    g.text("No battery — this PC runs on mains power", x + 18.0, y + 44.0, w - 36.0, 60.0, 13.0, MEDIUM, Align::Left, FAINT);
                } else {
                    let (bx, by, bw, bh) = (x + 18.0, y + 52.0, 92.0, 44.0);
                    g.stroke_rrect(bx, by, bw, bh, 12.0, 2.0, hex(0xFFFFFF, 0.4));
                    g.fill_rrect(bx + bw + 3.0, by + 14.0, 5.0, 16.0, 2.5, hex(0xFFFFFF, 0.4));
                    let c = if ac { GREEN } else if pct <= 20 { RED } else { WHITE };
                    g.fill_rrect(bx + 5.0, by + 5.0, ((bw - 10.0) * pct as f32 / 100.0).max(4.0), bh - 10.0, 8.0, c);
                    roll_text(a, g, "wbatt", &format!("{pct}%"), x + 126.0, y + 48.0, w - 140.0, 32.0, 26.0, BOLD, Align::Left, WHITE);
                    let st = if ac { "Plugged in".to_string() } else { battery_left().unwrap_or_else(|| "On battery".into()) };
                    g.text(&st, x + 126.0, y + 82.0, w - 140.0, 20.0, 12.5, MEDIUM, Align::Left, DIM);
                }
            }
            Widget::Moon => {
                let (age, illum) = crate::store::moon(now);
                moon_glyph(g, x + 56.0, y + 86.0, 32.0, age, hex(0xF5F0E1, 1.0));
                g.text(crate::store::moon_name(age), x + 104.0, y + 58.0, w - 120.0, 24.0, 16.0, SEMIBOLD, Align::Left, WHITE);
                g.text(&format!("{}% illuminated", (illum * 100.0).round()), x + 104.0, y + 84.0, w - 120.0, 20.0, 12.5, MEDIUM, Align::Left, DIM);
            }
            Widget::Countdown => {
                let wc = &a.store.widgets;
                match crate::store::days_until(&local_at(now).key(), &wc.countdown_date) {
                    Some(d) => {
                        g.text(&wc.countdown_title, x + 18.0, y + 36.0, w - 36.0, 22.0, 15.0, SEMIBOLD, Align::Left, WHITE);
                        roll_text(a, g, "wcount", &d.abs().to_string(), x + 18.0, y + 60.0, w - 36.0, 50.0, 44.0, BOLD, Align::Left, PURPLE);
                        g.text(if d >= 0 { if d == 1 { "day to go" } else { "days to go" } } else { "days ago" }, x + 18.0, y + 110.0, w - 36.0, 20.0, 13.0, MEDIUM, Align::Left, DIM);
                    }
                    None => g.text("Set a countdown date in Settings", x + 18.0, y + 44.0, w - 36.0, 40.0, 13.0, MEDIUM, Align::Left, FAINT),
                }
            }
        }
        g.set_xf(old);
        if let Some(t) = tap {
            self.hit([x, y, w, h], t);
        }
    }


}
