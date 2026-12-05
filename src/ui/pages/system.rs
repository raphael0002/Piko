//! System monitor (real counters, sampled only while shown), Gaming (game mode and the numbers
//! that matter while playing) and Developer (local servers you're running).

use super::super::*;
use crate::sysmon::{bytes, rate, Sample};

impl Ui<'_> {
    /// A metric card: label, big value, detail, sparkline.
    #[allow(clippy::too_many_arguments)]
    fn metric(&self, x: f32, y: f32, w: f32, h: f32, glyph: char, label: &str, value: &str, detail: &str, hist: &[f32], c: Rgba) {
        let g = self.g;
        g.fill_rrect(x, y, w, h, 16.0, hex(0xFFFFFF, 0.06));
        g.icon(glyph, x + 18.0, y + 18.0, 12.0, c);
        g.text(label, x + 32.0, y + 7.0, w - 40.0, 22.0, 12.0, SEMIBOLD, Align::Left, DIM);
        g.text(value, x + 14.0, y + 28.0, w - 28.0, 30.0, 22.0, SEMIBOLD, Align::Left, WHITE);
        g.text(detail, x + 14.0, y + 56.0, w - 28.0, 18.0, 11.0, MEDIUM, Align::Left, FAINT);
        self.spark(x + 10.0, y + h - 34.0, w - 20.0, 26.0, hist, c);
    }

    pub(in crate::ui) fn monitor(&mut self, l: f32, w: f32) {
        let a = self.a;
        let x = l + PAD;
        let cw = w - PAD * 2.0;
        self.title(x, "System", "updated every second while open");
        let Some(s) = a.sys_hist.back().copied() else {
            return self.empty(l, TOP + 10.0, w, 180.0, ic::CPU, "Reading…", "", None);
        };
        let h: Vec<Sample> = a.sys_hist.iter().copied().collect();
        let series = |f: &dyn Fn(&Sample) -> f32| -> Vec<f32> { h.iter().map(f).collect() };
        let (cols, gap) = (3.0, 10.0);
        let (cwid, ch) = ((cw - gap * (cols - 1.0)) / cols, 98.0);
        let (y0, y1) = (TOP + 26.0, TOP + 26.0 + ch + gap);
        self.metric(x, y0, cwid, ch, ic::CPU, "CPU", &format!("{:.0}%", s.cpu), "all cores", &series(&|s| s.cpu / 100.0), BLUE);
        match s.gpu {
            Some(gpu) => self.metric(x + cwid + gap, y0, cwid, ch, ic::GAME, "GPU", &format!("{gpu:.0}%"), "3D engine", &series(&|s| s.gpu.unwrap_or(0.0) / 100.0), PURPLE),
            None => self.metric(x + cwid + gap, y0, cwid, ch, ic::GAME, "GPU", "—", "Counters unavailable on this PC", &[], FAINT),
        }
        let mem = s.mem_used as f32 / s.mem_total.max(1) as f32;
        self.metric(x + 2.0 * (cwid + gap), y0, cwid, ch, ic::GAUGE, "Memory", &format!("{:.0}%", mem * 100.0), &format!("{} of {}", bytes(s.mem_used), bytes(s.mem_total)), &series(&|s| s.mem_used as f32 / s.mem_total.max(1) as f32), GREEN);
        let peak = h.iter().map(|s| s.rx.max(s.tx)).fold(1.0f64, f64::max);
        self.metric(x, y1, cwid, ch, ic::WIFI, "Network", &format!("↓ {}", rate(s.rx)), &format!("↑ {}", rate(s.tx)), &series(&|s| (s.rx / peak) as f32), CYAN);
        let disk = s.disk_used as f32 / s.disk_total.max(1) as f32;
        let g = self.g;
        let dx = x + cwid + gap;
        g.fill_rrect(dx, y1, cwid, ch, 16.0, hex(0xFFFFFF, 0.06));
        g.icon(ic::FOLDER, dx + 18.0, y1 + 18.0, 12.0, ORANGE);
        g.text("Disk", dx + 32.0, y1 + 7.0, cwid - 40.0, 22.0, 12.0, SEMIBOLD, Align::Left, DIM);
        g.text(&format!("{} free", bytes(s.disk_total.saturating_sub(s.disk_used))), dx + 14.0, y1 + 28.0, cwid - 28.0, 30.0, 20.0, SEMIBOLD, Align::Left, WHITE);
        g.text(&format!("{} of {} used", bytes(s.disk_used), bytes(s.disk_total)), dx + 14.0, y1 + 56.0, cwid - 28.0, 18.0, 11.0, MEDIUM, Align::Left, FAINT);
        self.bar(dx + 14.0, y1 + ch - 22.0, cwid - 28.0, disk, if disk > 0.9 { RED } else { ORANGE });
        // Battery (or power source).
        let bx = x + 2.0 * (cwid + gap);
        g.fill_rrect(bx, y1, cwid, ch, 16.0, hex(0xFFFFFF, 0.06));
        let (has, pct, ac) = a.battery;
        g.icon(ic::BOLT, bx + 18.0, y1 + 18.0, 12.0, if ac { GREEN } else { WHITE });
        g.text("Power", bx + 32.0, y1 + 7.0, cwid - 40.0, 22.0, 12.0, SEMIBOLD, Align::Left, DIM);
        if has {
            g.text(&format!("{pct}%"), bx + 14.0, y1 + 28.0, cwid - 28.0, 30.0, 22.0, SEMIBOLD, Align::Left, WHITE);
            let st = if ac { "Plugged in".to_string() } else { battery_left().unwrap_or_else(|| "On battery".into()) };
            g.text(&format!("{st}{}", if a.saver { " · Battery saver" } else { "" }), bx + 14.0, y1 + 56.0, cwid - 28.0, 18.0, 11.0, MEDIUM, Align::Left, FAINT);
            self.bar(bx + 14.0, y1 + ch - 22.0, cwid - 28.0, pct as f32 / 100.0, if ac { GREEN } else if pct <= 20 { RED } else { WHITE });
        } else {
            g.text("Mains power", bx + 14.0, y1 + 28.0, cwid - 28.0, 30.0, 18.0, SEMIBOLD, Align::Left, WHITE);
            g.text("No battery in this PC", bx + 14.0, y1 + 56.0, cwid - 28.0, 18.0, 11.0, MEDIUM, Align::Left, FAINT);
        }
    }

    pub(in crate::ui) fn gaming(&mut self, l: f32, w: f32) {
        let (a, g) = (self.a, self.g);
        let x = l + PAD;
        let cw = w - PAD * 2.0;
        self.title(x, "Gaming", "");
        let on = a.game;
        // Big switch card.
        let (cy, ch) = (TOP + 26.0, 74.0);
        let act = Act::GameToggle;
        let hv = a.hov(act);
        g.fill_rrect(x, cy, cw * 0.55, ch, 18.0, if on { with_alpha(GREEN, 0.2 + 0.06 * hv) } else { hex(0xFFFFFF, 0.06 + 0.05 * hv) });
        g.icon(ic::GAME, x + 30.0, cy + ch / 2.0, 20.0, if on { GREEN } else { WHITE });
        g.text(if on { "Game mode is on" } else { "Game mode" }, x + 58.0, cy + 12.0, cw * 0.55 - 70.0, 24.0, 15.0, SEMIBOLD, Align::Left, WHITE);
        g.text(if on { "Only reminders and calls get through" } else { "Quiet the notch while you play" }, x + 58.0, cy + 36.0, cw * 0.55 - 70.0, 20.0, 12.0, MEDIUM, Align::Left, DIM);
        self.hit([x, cy, cw * 0.55, ch], act);
        // Automatic.
        let ax = x + cw * 0.55 + 10.0;
        let aw = x + cw - ax;
        let auto = a.store.settings.game_auto;
        let act2 = Act::GameAuto;
        let hv2 = a.hov(act2);
        g.fill_rrect(ax, cy, aw, ch, 18.0, hex(0xFFFFFF, 0.06 + 0.05 * hv2));
        g.text("Automatic", ax + 16.0, cy + 12.0, aw - 80.0, 24.0, 14.0, SEMIBOLD, Align::Left, WHITE);
        g.text("On while a game or video is full screen", ax + 16.0, cy + 36.0, aw - 80.0, 20.0, 11.5, MEDIUM, Align::Left, DIM);
        // switch
        let (tx, ty) = (ax + aw - 58.0, cy + ch / 2.0 - 13.0);
        g.fill_rrect(tx, ty, 44.0, 26.0, 13.0, if auto { GREEN } else { hex(0xFFFFFF, 0.2) });
        g.circle(if auto { tx + 31.0 } else { tx + 13.0 }, ty + 13.0, 10.0, WHITE);
        self.hit([ax, cy, aw, ch], act2);
        // Live numbers while this page is open (no overlay in games, no injection).
        let my = cy + ch + 12.0;
        if let Some(s) = a.sys_hist.back() {
            let items = [
                ("CPU", format!("{:.0}%", s.cpu)),
                ("GPU", s.gpu.map_or("—".to_string(), |v| format!("{v:.0}%"))),
                ("Memory", format!("{:.0}%", s.mem_used as f32 / s.mem_total.max(1) as f32 * 100.0)),
                ("Network", format!("↓ {}", rate(s.rx))),
            ];
            let iw = (cw - 30.0) / 4.0;
            for (i, (k, v)) in items.iter().enumerate() {
                let ix = x + i as f32 * (iw + 10.0);
                g.fill_rrect(ix, my, iw, 50.0, 14.0, hex(0xFFFFFF, 0.05));
                g.text(k, ix + 12.0, my + 4.0, iw - 24.0, 20.0, 11.5, MEDIUM, Align::Left, DIM);
                g.text(v, ix + 12.0, my + 22.0, iw - 24.0, 24.0, 16.0, SEMIBOLD, Align::Left, WHITE);
            }
        }
        g.text("FPS isn't shown: reading it needs hooks into games, which anti-cheat software rightly blocks.", x, my + 58.0, cw, 18.0, 11.0, MEDIUM, Align::Left, FAINT);
    }

    pub(in crate::ui) fn developer(&mut self, l: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let x = l + PAD;
        let cw = w - PAD * 2.0;
        self.title(x, "Developer", "local servers you're running");
        let (y0, vh) = (TOP + 26.0, h - TOP - 38.0);
        if a.servers.is_empty() {
            return self.empty(l, y0, w, vh, ic::CODE, "No local servers running", "Start a dev server (Node, Python, .NET, Go…) and it appears here with Open and Stop", Some(("Automations", Act::Tab(Page::Automations))));
        }
        let stride = 48.0;
        let off = self.scroll(Page::Developer, vh, a.servers.len() as f32 * stride - 4.0);
        self.push_clip([x - 4.0, y0, cw + 8.0, vh]);
        for (i, s) in a.servers.iter().enumerate() {
            let y = y0 + i as f32 * stride - off;
            if y + 44.0 < y0 || y > y0 + vh {
                continue;
            }
            self.row_bg([x, y, cw, 44.0], None, false);
            g.icon(ic::CODE, x + 22.0, y + 22.0, 14.0, CYAN);
            g.text(&format!("localhost:{}", s.port), x + 44.0, y + 4.0, cw - 240.0, 20.0, 13.5, SEMIBOLD, Align::Left, WHITE);
            g.text(&format!("{} · process {}", s.name, s.pid), x + 44.0, y + 23.0, cw - 240.0, 18.0, 11.5, MEDIUM, Align::Left, DIM);
            self.buttons_right(x + cw - 10.0, y + 9.0, &[("Stop", Some(ic::STOP), Act::ServerStop(i), Style::Danger), ("Open", Some(ic::OPEN), Act::ServerOpen(i), Style::Plain)]);
        }
        self.pop_clip();
    }
}

/// "3 h 10 min left" from Windows' estimate, when it has one.
fn battery_left() -> Option<String> {
    let mut s = windows::Win32::System::Power::SYSTEM_POWER_STATUS::default();
    unsafe { windows::Win32::System::Power::GetSystemPowerStatus(&mut s).ok()? };
    let secs = s.BatteryLifeTime;
    (secs != u32::MAX && secs > 0).then(|| format!("{} h {} min left", secs / 3600, secs / 60 % 60))
}
