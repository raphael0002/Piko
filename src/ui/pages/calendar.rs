//! Calendar (month + the picked day's agenda), Notifications (grouped by app) and Meetings
//! (the current or next call, microphone and camera state).

use super::super::*;
use crate::settings::{SEC_CALENDAR, SEC_NOTIFY};
use crate::store::DAY_MS;

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

fn when_text(e: &crate::calendar::Event, now: i64) -> String {
    if e.all_day {
        "All day".into()
    } else if e.start <= now && now < e.end {
        format!("Now · until {}", local_at(e.end).hhmm())
    } else {
        format!("{}–{}", local_at(e.start).hhmm(), local_at(e.end).hhmm())
    }
}

impl Ui<'_> {
    pub(in crate::ui) fn calendar(&mut self, l: f32, w: f32) {
        let (a, g) = (self.a, self.g);
        let now = now_ms();
        let today = local_at(now);
        // ---- month (Monday first): ‹ › flip months, a day shows its agenda on the right ----
        let (wx, ww) = (l + PAD, 214.0);
        g.fill_rrect(wx - 6.0, TOP - 12.0, ww, 214.0, 18.0, hex(0xFFFFFF, 0.06));
        let (cy_, cm) = a.cal_month();
        let title = if cy_ == today.year as i64 { MONTHS[(cm - 1) as usize].to_string() } else { format!("{} {cy_}", MONTHS[(cm - 1) as usize]) };
        g.text(&title, wx + 8.0, TOP - 8.0, ww - 70.0, 24.0, 15.0, SEMIBOLD, Align::Left, if a.cal_offset == 0 { WHITE } else { ORANGE });
        for (d, cx, glyph) in [(-1i8, wx + ww - 52.0, ic::BACK), (1, wx + ww - 24.0, ic::FORWARD)] {
            let c = mix(DIM, WHITE, a.hov(Act::CalMonth(d)));
            self.round_button(cx, TOP + 4.0, 12.0, Act::CalMonth(d), |g| g.icon(glyph, cx, TOP + 4.0, 10.0, c));
        }
        if a.cal_offset != 0 {
            self.text_button([wx + ww - 116.0, TOP - 6.0, 50.0, 20.0], "Today", Act::CalMonth(0));
        }
        for (d, s) in ["M", "T", "W", "T", "F", "S", "S"].iter().enumerate() {
            g.text(s, wx + 8.0 + d as f32 * 28.0, TOP + 18.0, 22.0, 14.0, 10.5, MEDIUM, Align::Center, FAINT);
        }
        let (lead, len) = crate::store::month_grid(cy_, cm);
        let key = |d: i64| crate::store::fmt_date(cy_, cm, d);
        let sel = a.cal_sel.filter(|s| s.0 == cy_ && s.1 == cm).map(|s| s.2);
        for d in 1..=len {
            let cell = lead + d - 1;
            let (col, row) = ((cell % 7) as f32, (cell / 7) as f32);
            let x = wx + 8.0 + col * 28.0;
            let y = TOP + 34.0 + row * 21.0;
            let k = key(d);
            let is_today = k == today.key();
            let picked = sel == Some(d);
            let act = Act::CalDay(d as u8);
            let hv = a.hov(act);
            if is_today {
                g.circle(x + 11.0, y + 9.0, 10.0, ORANGE);
            } else if picked {
                g.circle(x + 11.0, y + 9.0, 10.0, hex(0xFFFFFF, 0.22));
            } else if hv > 0.01 {
                g.circle(x + 11.0, y + 9.0, 10.0, hex(0xFFFFFF, 0.1 * hv));
            }
            g.text(&d.to_string(), x, y, 22.0, 18.0, 12.0, if is_today { BOLD } else { MEDIUM }, Align::Center, if is_today { BLACK } else if col >= 5.0 { DIM } else { WHITE });
            let busy = a.events.iter().any(|e| local_at(e.start).key() == k) || a.store.todos.iter().any(|t| !t.done && t.due.is_some_and(|dd| local_at(dd).key() == k));
            if busy {
                g.circle(x + 11.0, y + 19.0, 1.6, if is_today { ORANGE } else { DIM });
            }
            self.hit([x - 2.0, y - 2.0, 26.0, 21.0], act);
        }
        // ---- agenda of the picked day (today by default) ----
        let ax = wx + ww + 18.0;
        let aw = l + w - PAD - ax;
        let (sy, sm, sd) = a.cal_sel.unwrap_or((today.year as i64, today.month as i64, today.day as i64));
        let day_ms = crate::store::local_midnight(now) + (crate::store::days_from_civil(sy, sm, sd) - crate::store::days_from_civil(today.year as i64, today.month as i64, today.day as i64)) * DAY_MS;
        let dl = local_at(day_ms + 12 * 3_600_000);
        let label = if dl.key() == today.key() { "Today".to_string() } else if dl.key() == local_at(now + DAY_MS).key() { "Tomorrow".to_string() } else { DAYS[dl.dow as usize % 7].to_string() };
        g.text(&label, ax, TOP - 8.0, aw, 24.0, 15.0, SEMIBOLD, Align::Left, WHITE);
        g.text(&format!("{} {}", dl.day, MONTHS[(dl.month as usize + 11) % 12]), ax, TOP - 8.0, aw, 24.0, 12.5, MEDIUM, Align::Right, FAINT);
        let k = dl.key();
        let mut evs: Vec<(usize, &crate::calendar::Event)> = a.events.iter().enumerate().filter(|(_, e)| local_at(e.start).key() == k).collect();
        evs.sort_by_key(|(_, e)| (!e.all_day, e.start));
        let tasks: Vec<&crate::store::Todo> = a.store.todos.iter().filter(|t| !t.done && t.due.is_some_and(|d| local_at(d).key() == k)).collect();
        let mut y = TOP + 24.0;
        if a.store.settings.ics_url.is_empty() && evs.is_empty() {
            self.empty(ax, y, aw, 160.0, ic::CALENDAR, "No calendar connected", "Paste a private iCal link from Google, Outlook or iCloud", Some(("Connect", Act::SettingsAt(SEC_CALENDAR))));
            return;
        }
        if evs.is_empty() && tasks.is_empty() {
            g.text(if a.cal_status.starts_with("Couldn't") { &a.cal_status } else { "Nothing scheduled" }, ax, y + 6.0, aw, 20.0, 13.0, MEDIUM, Align::Left, FAINT);
            return;
        }
        let join_idx: Vec<usize> = a.upcoming_events(now).iter().map(|e| *e as *const crate::calendar::Event as usize).collect();
        for (_, e) in evs.iter().take(4) {
            let live = !e.all_day && e.start <= now && now < e.end;
            g.fill_rrect(ax, y + 7.0, 3.0, 26.0, 1.5, if live { GREEN } else { BLUE });
            let has_join = e.join.is_some() && e.end > now;
            let tw = aw - 12.0 - if has_join { 64.0 } else { 0.0 };
            g.text(&e.title, ax + 12.0, y + 3.0, tw, 20.0, 13.5, SEMIBOLD, Align::Left, WHITE);
            g.text(&when_text(e, now), ax + 12.0, y + 21.0, tw, 17.0, 11.5, MEDIUM, Align::Left, if live { GREEN } else { DIM });
            if has_join {
                // Join opens only the event's verified https meeting link.
                if let Some(slot) = join_idx.iter().position(|p| *p == (*e as *const crate::calendar::Event as usize)) {
                    self.button(ax + aw - 56.0, y + 8.0, "Join", None, Act::Join(slot), if live { Style::Primary } else { Style::Plain });
                }
            }
            y += 44.0;
        }
        for t in tasks.iter().take(4usize.saturating_sub(evs.len().min(4))) {
            g.icon(ic::TASKS, ax + 8.0, y + 20.0, 12.0, ORANGE);
            g.text(&t.text, ax + 24.0, y + 3.0, aw - 24.0, 20.0, 13.5, MEDIUM, Align::Left, WHITE);
            g.text(&t.due.map(|d| local_at(d).hhmm()).unwrap_or_default(), ax + 24.0, y + 21.0, aw - 24.0, 17.0, 11.5, MEDIUM, Align::Left, DIM);
            y += 44.0;
        }
        let more = (evs.len() + tasks.len()).saturating_sub(4);
        if more > 0 {
            g.text(&format!("+{more} more"), ax, y, aw, 18.0, 11.5, MEDIUM, Align::Left, FAINT);
        }
    }

    pub(in crate::ui) fn notifications(&mut self, l: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let now = now_ms();
        let x = l + PAD;
        let cw = w - PAD * 2.0;
        let notes: Vec<&crate::notify::Note> = a.visible_notes().collect();
        self.title(x, "Notifications", &if notes.is_empty() { String::new() } else { format!("{}", notes.len()) });
        if !a.store.settings.notifications {
            return self.empty(l, TOP + 10.0, w, h - TOP - 20.0, ic::BELL, "Notifications are off", "Islet can show who's messaging and let you open it here", Some(("Turn on in Settings", Act::SettingsAt(SEC_NOTIFY))));
        }
        if !notes.is_empty() {
            self.buttons_right(l + w - PAD, TOP - 8.0, &[("Clear all", None, Act::NotesClear, Style::Danger)]);
        }
        if notes.is_empty() {
            let live = crate::notify::LIVE.load(std::sync::atomic::Ordering::Relaxed);
            let sub = if live { "New notifications from your apps appear here" } else { "Allow notification access in Windows Settings → Privacy & security → Notifications" };
            return self.empty(l, TOP + 20.0, w, h - TOP - 30.0, ic::CHECK, "You're all caught up", sub, None);
        }
        // Grouped by app, newest first: one card per app with how many more (iOS stacks).
        let mut groups: Vec<(&crate::notify::Note, usize)> = Vec::new();
        for n in &notes {
            match groups.iter_mut().find(|(g0, _)| g0.app == n.app) {
                Some(g0) => g0.1 += 1,
                None => groups.push((n, 1)),
            }
        }
        let (y0, vh, stride) = (TOP + 26.0, h - TOP - 38.0, 54.0);
        let off = self.scroll(Page::Notifications, vh, groups.len() as f32 * stride - 6.0);
        self.push_clip([x - 4.0, y0, cw + 8.0, vh]);
        for (i, (n, count)) in groups.iter().enumerate() {
            let y = y0 + i as f32 * stride - off;
            if y + 48.0 < y0 || y > y0 + vh {
                continue;
            }
            let act = Act::Note(n.id);
            if *count > 1 {
                // More from this app: a thin tab peeking out below the card (never behind it,
                // where it would show through the translucent card).
                g.fill_rrect(x + 12.0, y + 46.0, cw - 24.0, 4.0, 2.0, hex(0xFFFFFF, 0.08));
            }
            let hv = self.row_bg([x, y, cw, 46.0], (!n.aumid.is_empty()).then_some(act), false);
            match a.note_icons.get(&n.id) {
                Some(img) => g.image(img, x + 10.0, y + 11.0, 24.0, 24.0, 6.0, 1.0),
                None => {
                    g.circle(x + 22.0, y + 23.0, 12.0, hex(0xFFFFFF, 0.14));
                    g.text(&n.app.chars().take(1).collect::<String>(), x + 10.0, y + 11.0, 24.0, 24.0, 12.0, BOLD, Align::Center, WHITE);
                }
            }
            let tw = cw - 44.0 - 120.0;
            let head = if n.title.is_empty() { n.app.clone() } else { n.title.clone() };
            g.text(&head, x + 44.0, y + 5.0, tw, 19.0, 13.0, SEMIBOLD, Align::Left, WHITE);
            let body = if n.body.is_empty() { n.app.clone() } else { one_line(&n.body, 160) };
            g.text(&body, x + 44.0, y + 23.0, tw, 18.0, 12.0, MEDIUM, Align::Left, DIM);
            let right = if *count > 1 { format!("{} · +{}", ago(n.at_ms, now), count - 1) } else { ago(n.at_ms, now) };
            let dh = a.hov(Act::NoteDismiss(n.id)).max(hv);
            if dh > 0.02 {
                self.mini(x + cw - 20.0, y + 23.0, ic::CLOSE, Act::NoteDismiss(n.id), DIM, "Dismiss");
                g.text(&right, x + cw - 150.0, y, 110.0, 46.0, 11.5, MEDIUM, Align::Right, FAINT);
            } else {
                g.text(&right, x + cw - 120.0, y, 110.0, 46.0, 11.5, MEDIUM, Align::Right, FAINT);
            }
        }
        self.pop_clip();
        self.scrollbar(x + cw + 6.0, y0, vh, off, groups.len() as f32 * stride - 6.0);
    }

    pub(in crate::ui) fn meetings(&mut self, l: f32, w: f32) {
        let (a, g) = (self.a, self.g);
        let now = now_ms();
        let x = l + PAD;
        let cw = w - PAD * 2.0;
        self.title(x, "Meetings", "");
        // The meeting on now, else the next one with a link today or tomorrow.
        let upcoming = a.upcoming_events(now);
        let pick = upcoming.iter().enumerate().find(|(_, e)| e.join.is_some() && !e.all_day && e.end > now);
        let (cx, cy, cwid, ch) = (x, TOP + 26.0, cw * 0.62, 116.0);
        g.fill_rrect(cx, cy, cwid, ch, 18.0, hex(0xFFFFFF, 0.06));
        match pick {
            Some((slot, e)) => {
                let live = e.start <= now;
                g.icon(ic::VIDEO, cx + 24.0, cy + 26.0, 15.0, if live { GREEN } else { BLUE });
                g.text(if live { "On now" } else { "Next meeting" }, cx + 44.0, cy + 14.0, cwid - 60.0, 22.0, 12.0, SEMIBOLD, Align::Left, if live { GREEN } else { DIM });
                g.text(&e.title, cx + 18.0, cy + 40.0, cwid - 36.0, 24.0, 16.0, SEMIBOLD, Align::Left, WHITE);
                let detail = if live {
                    format!("{} min left · until {}", ((e.end - now) / 60_000).max(1), local_at(e.end).hhmm())
                } else {
                    let mins = (e.start - now) / 60_000;
                    let when = if mins < 60 { format!("in {} min", mins.max(1)) } else { format!("at {}", local_at(e.start).hhmm()) };
                    format!("{when} · {}–{}", local_at(e.start).hhmm(), local_at(e.end).hhmm())
                };
                g.text(&detail, cx + 18.0, cy + 64.0, cwid - 36.0, 20.0, 12.5, MEDIUM, Align::Left, DIM);
                if live {
                    let f = (now - e.start) as f32 / (e.end - e.start).max(1) as f32;
                    self.bar(cx + 18.0, cy + 94.0, cwid - 130.0, f, GREEN);
                }
                self.button(cx + cwid - 82.0, cy + ch - 38.0, "Join", Some(ic::VIDEO), Act::Join(slot), Style::Primary);
            }
            None if a.store.settings.ics_url.is_empty() => {
                self.empty(cx, cy, cwid, ch, ic::CALENDAR, "Connect a calendar", "Meetings with a Zoom, Meet, Teams or Webex link show here", Some(("Connect", Act::SettingsAt(SEC_CALENDAR))));
            }
            None => {
                self.empty(cx, cy, cwid, ch, ic::VIDEO, "No meetings with a link", "Today and tomorrow are clear", None);
            }
        }
        // Microphone (the system mute, which every app hears) and who's using camera / mic.
        let rx = cx + cwid + 12.0;
        let rw = x + cw - rx;
        let muted = a.mic_muted.unwrap_or(false);
        let act = Act::Quick(2);
        let hv = a.hov(act);
        g.fill_rrect(rx, cy, rw, 52.0, 16.0, if muted { with_alpha(RED, 0.22 + 0.08 * hv) } else { hex(0xFFFFFF, 0.06 + 0.06 * hv) });
        g.icon(if muted { ic::MIC_OFF } else { ic::MIC }, rx + 24.0, cy + 26.0, 15.0, if muted { RED } else { WHITE });
        g.text(if muted { "Microphone off" } else { "Microphone on" }, rx + 44.0, cy + 6.0, rw - 50.0, 20.0, 13.0, SEMIBOLD, Align::Left, WHITE);
        g.text("Every app · click to switch", rx + 44.0, cy + 25.0, rw - 50.0, 18.0, 11.0, MEDIUM, Align::Left, DIM);
        if a.mic_muted.is_some() {
            self.hit([rx, cy, rw, 52.0], act);
        }
        let mut py = cy + 62.0;
        let state = |on: Option<&String>, what: &str| -> (String, Rgba) {
            match on {
                Some(app) => (format!("{what} in use · {app}"), if what == "Camera" { GREEN } else { ORANGE }),
                None => (format!("{what} not in use"), FAINT),
            }
        };
        for (glyph, (text, c)) in [(ic::CAMERA, state(a.privacy.cam.as_ref(), "Camera")), (ic::MIC, state(a.privacy.mic.as_ref(), "Microphone"))] {
            g.icon(glyph, rx + 12.0, py + 12.0, 12.0, c);
            g.text(&text, rx + 28.0, py, rw - 28.0, 24.0, 12.0, MEDIUM, Align::Left, if c == FAINT { FAINT } else { WHITE });
            py += 26.0;
        }
        // Later today.
        let later: Vec<&&crate::calendar::Event> = upcoming.iter().filter(|e| e.start > now && !e.all_day).skip(if pick.is_some_and(|p| p.1.start > now) { 1 } else { 0 }).take(2).collect();
        let mut ly = cy + ch + 12.0;
        for e in later {
            g.text(&format!("{}  {}", local_at(e.start).hhmm(), e.title), x + 4.0, ly, cw - 8.0, 20.0, 12.5, MEDIUM, Align::Left, DIM);
            ly += 22.0;
        }
    }
}
