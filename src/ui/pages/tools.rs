//! Launcher, Downloads, Screenshots, Workspaces, Automations, Packages and Integrations.

use super::super::*;
use crate::runner::Tag;
use crate::settings::{SEC_ASK, SEC_CALENDAR, SEC_MUSIC, SEC_NOTIFY, SEC_PHONE};

impl Ui<'_> {
    pub(in crate::ui) fn launcher(&mut self, l: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let x = l + PAD;
        let cw = w - PAD * 2.0;
        self.field([x, TOP - 8.0, cw, 36.0], Field::AppSearch, "Search apps — type and press Enter", ic::SEARCH, Act::LauncherSearch, BLUE, false);
        let q = a.text_of(Field::AppSearch);
        let items = a.launcher_items();
        let (y0, vh) = (TOP + 38.0, h - TOP - 46.0);
        if a.apps.is_empty() {
            return self.empty(l, y0, w, vh, ic::APPS, "Finding your apps…", "", None);
        }
        if items.is_empty() {
            return if q.trim().is_empty() {
                self.empty(l, y0, w, vh, ic::APPS, "Search for any app", "Hover an app and pin it to keep it here", None)
            } else {
                self.empty(l, y0, w, vh, ic::SEARCH, "No apps match", "", None)
            };
        }
        // A grid of icons: 7 per row, scrolls when a search finds more.
        let per = crate::app::LAUNCHER_SLOTS / 2;
        let cell = cw / per as f32;
        let rh = 82.0;
        let rows = items.len().div_ceil(per);
        let off = self.scroll(Page::Launcher, vh, rows as f32 * rh);
        self.push_clip([x - 4.0, y0, cw + 8.0, vh]);
        for (i, app) in items.iter().enumerate() {
            let (col, row) = ((i % per) as f32, (i / per) as f32);
            let cx = x + col * cell + cell / 2.0;
            let y = y0 + row * rh - off;
            if y + rh < y0 || y > y0 + vh {
                continue;
            }
            let act = Act::App(i);
            let (hv, pr) = self.fb(act);
            let hv = hv.max(a.hov(Act::AppPin(i)));
            let pinned = a.store.launcher_pins.contains(&app.id);
            scaled(g, 1.0 - 0.06 * pr, cx, y + 30.0, || {
                if hv > 0.01 || (i == 0 && !q.trim().is_empty()) {
                    g.fill_rrect(cx - cell / 2.0 + 4.0, y + 2.0, cell - 8.0, rh - 6.0, 14.0, hex(0xFFFFFF, 0.04 + 0.07 * hv));
                }
                let key = path_key(&crate::launcher::shell_path(&app.id));
                match a.thumbs.get(&key) {
                    Some(img) => g.image(img, cx - 20.0, y + 10.0, 40.0, 40.0, 8.0, 1.0),
                    None => {
                        g.fill_rrect(cx - 20.0, y + 10.0, 40.0, 40.0, 10.0, hex(0xFFFFFF, 0.1));
                        g.text(&app.name.chars().take(1).collect::<String>(), cx - 20.0, y + 10.0, 40.0, 40.0, 16.0, BOLD, Align::Center, WHITE);
                    }
                }
                g.text(&app.name, cx - cell / 2.0 + 6.0, y + 54.0, cell - 12.0, 18.0, 11.0, MEDIUM, Align::Center, WHITE);
            });
            self.hit([cx - cell / 2.0 + 4.0, y + 2.0, cell - 8.0, rh - 6.0], act);
            if hv > 0.01 || pinned {
                let (px, py) = (cx + cell / 2.0 - 16.0, y + 14.0);
                let c = if pinned { ORANGE } else { DIM };
                faded(g, if pinned { 1.0 } else { hv }, || g.icon(if pinned { ic::PIN } else { ic::PIN }, px, py, 10.0, c));
                if hv > 0.01 {
                    self.hit([px - 10.0, py - 10.0, 20.0, 20.0], Act::AppPin(i));
                    if a.hov(Act::AppPin(i)) > 0.6 {
                        self.tip = Some((if pinned { "Unpin" } else { "Pin" }.into(), px, py + 12.0));
                    }
                }
            }
        }
        self.pop_clip();
    }

    pub(in crate::ui) fn downloads(&mut self, l: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let x = l + PAD;
        let cw = w - PAD * 2.0;
        self.title(x, "Downloads", if a.dl.active.is_empty() { "" } else { "downloading" });
        self.buttons_right(l + w - PAD, TOP - 8.0, &[("Open folder", Some(ic::FOLDER_OPEN), Act::OpenFolder(0), Style::Plain)]);
        let (mut y0, mut vh) = (TOP + 26.0, h - TOP - 38.0);
        // In progress: name, bytes so far, speed. The total isn't known from the folder, so the
        // bar is a sweep (never a made-up percentage).
        for d in a.dl.active.iter().take(2) {
            g.fill_rrect(x, y0, cw, 46.0, 12.0, with_alpha(BLUE, 0.1));
            g.icon(ic::DOWNLOAD, x + 20.0, y0 + 23.0, 14.0, BLUE);
            g.text(&d.name, x + 40.0, y0 + 5.0, cw - 200.0, 20.0, 13.5, SEMIBOLD, Align::Left, WHITE);
            sweep(a, g, x + 40.0, y0 + 31.0, cw - 200.0, 4.0, BLUE);
            let right = if d.rate > 0.0 { format!("{} · {}", fmt_size(d.bytes), crate::sysmon::rate(d.rate)) } else { fmt_size(d.bytes) };
            g.text(&right, x + cw - 150.0, y0, 138.0, 46.0, 12.0, MEDIUM, Align::Right, DIM);
            y0 += 52.0;
            vh -= 52.0;
        }
        if a.dl.recent.is_empty() {
            if a.dl.active.is_empty() {
                self.empty(l, y0, w, vh, ic::DOWNLOAD, "Nothing downloaded yet", "Downloads from any browser appear here as they arrive", None);
            }
            return;
        }
        let now = now_ms();
        let stride = 44.0;
        let off = self.scroll(Page::Downloads, vh, a.dl.recent.len() as f32 * stride - 4.0);
        self.push_clip([x - 4.0, y0, cw + 8.0, vh]);
        for (i, d) in a.dl.recent.iter().enumerate() {
            let y = y0 + i as f32 * stride - off;
            if y + 40.0 < y0 || y > y0 + vh {
                continue;
            }
            let act = Act::DlOpen(i);
            let hv = self.row_bg([x, y, cw, 40.0], Some(act), false).max(a.hov(Act::DlReveal(i))).max(a.hov(Act::DlShelf(i)));
            match a.thumbs.get(&path_key(&d.path)) {
                Some(img) => g.image(img, x + 10.0, y + 8.0, 24.0, 24.0, 5.0, 1.0),
                None => g.icon(ic::DOC, x + 22.0, y + 20.0, 13.0, DIM),
            }
            let risky = crate::share::is_risky_download(&d.path);
            g.text(file_name(&d.path), x + 44.0, y, cw - 260.0, 40.0, 13.0, MEDIUM, Align::Left, WHITE);
            g.text(&format!("{} · {}", fmt_size(d.size), ago(d.at, now)), x + cw - 250.0, y, 140.0, 40.0, 11.5, MEDIUM, Align::Right, FAINT);
            if hv > 0.01 {
                self.mini(x + cw - 20.0, y + 20.0, ic::FOLDER, Act::DlShelf(i), DIM, "Keep on shelf");
                self.mini(x + cw - 52.0, y + 20.0, ic::FOLDER_OPEN, Act::DlReveal(i), DIM, "Show in folder");
                self.mini(x + cw - 84.0, y + 20.0, if risky { ic::SHIELD } else { ic::OPEN }, Act::DlOpen(i), DIM, if risky { "Programs open in their folder, never from here" } else { "Open" });
            }
        }
        self.pop_clip();
    }

    pub(in crate::ui) fn screenshots(&mut self, l: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let x = l + PAD;
        let cw = w - PAD * 2.0;
        self.title(x, "Screenshots", &if a.shots.is_empty() { String::new() } else { format!("{} recent", a.shots.len()) });
        self.buttons_right(l + w - PAD, TOP - 8.0, &[("Folder", Some(ic::FOLDER_OPEN), Act::OpenFolder(1), Style::Plain), ("Snip", Some(ic::SCISSORS), Act::Snip, Style::Primary)]);
        let (ay, ah) = (TOP + 26.0, h - TOP - 40.0);
        if a.shots.is_empty() {
            return self.empty(x, ay, cw, ah, ic::IMAGE, "No screenshots yet", "Win + PrtScn, or Snip: they show up here to copy, keep or share", None);
        }
        let view = [x - 4.0, ay, cw + 8.0, ah];
        let tw = 132.0;
        let stride = tw + 10.0;
        let content = a.shots.len() as f32 * stride - 10.0;
        let max = (content - view[2]).max(0.0);
        a.scroll_max.borrow_mut().insert(Page::Screenshots, max);
        let off = a.shots_x.value.clamp(0.0, max + 40.0);
        self.push_clip(view);
        for (i, p) in a.shots.iter().enumerate() {
            let tx = view[0] + i as f32 * stride - off;
            if tx + tw < view[0] || tx > view[0] + view[2] {
                continue;
            }
            let act = Act::ShotOpen(i);
            let (hv, pr) = self.fb(act);
            let hv = hv.max(a.hov(Act::ShotCopy(i))).max(a.hov(Act::ShotShelf(i))).max(a.hov(Act::ShotDelete(i)));
            let th = ah - 24.0;
            scaled(g, 1.0 - 0.04 * pr, tx + tw / 2.0, ay + th / 2.0, || {
                g.fill_rrect(tx, ay, tw, th, 12.0, hex(0xFFFFFF, 0.06));
                if let Some(img) = a.thumbs.get(&path_key(p)) {
                    g.image(img, tx, ay, tw, th, 12.0, 1.0);
                }
            });
            self.hit([tx, ay, tw, th], act);
            g.text(file_name(p), tx, ay + th + 4.0, tw, 18.0, 11.0, MEDIUM, Align::Center, DIM);
            if hv > 0.01 {
                let by = ay + th - 18.0;
                faded(g, hv, || g.fill_rrect(tx + 4.0, by - 14.0, tw - 8.0, 28.0, 10.0, hex(0x000000, 0.6)));
                self.mini(tx + 22.0, by, ic::COPY, Act::ShotCopy(i), WHITE, "Copy");
                self.mini(tx + 52.0, by, ic::FOLDER, Act::ShotShelf(i), WHITE, "Keep on shelf");
                self.mini(tx + tw - 22.0, by, ic::DELETE, Act::ShotDelete(i), WHITE, "Move to Recycle Bin");
            }
        }
        self.pop_clip();
    }

    pub(in crate::ui) fn workspaces(&mut self, l: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let x = l + PAD;
        let cw = w - PAD * 2.0;
        self.title(x, "Workspaces", "apps that open together");
        self.buttons_right(l + w - PAD, TOP - 8.0, &[("Save open apps", Some(ic::ADD), Act::WsSave, Style::Primary)]);
        let (y0, vh) = (TOP + 26.0, h - TOP - 38.0);
        let ws = &a.store.workspaces;
        if ws.is_empty() {
            return self.empty(l, y0, w, vh, ic::WORKSPACE, "No workspaces yet", "Open the apps you use together, then Save open apps. Launch them all in one click later.", None);
        }
        let stride = 52.0;
        let off = self.scroll(Page::Workspaces, vh, ws.len() as f32 * stride - 4.0);
        self.push_clip([x - 4.0, y0, cw + 8.0, vh]);
        for (i, wsp) in ws.iter().enumerate() {
            let y = y0 + i as f32 * stride - off;
            if y + 48.0 < y0 || y > y0 + vh {
                continue;
            }
            self.row_bg([x, y, cw, 48.0], None, false);
            g.icon(ic::WORKSPACE, x + 22.0, y + 24.0, 15.0, WHITE);
            g.text(&wsp.name, x + 44.0, y + 5.0, cw - 250.0, 20.0, 13.5, SEMIBOLD, Align::Left, WHITE);
            let names: Vec<String> = wsp.apps.iter().map(|p| crate::launcher::exe_name(p)).collect();
            g.text(&format!("{} apps · {}", names.len(), names.join(", ")), x + 44.0, y + 25.0, cw - 250.0, 18.0, 11.5, MEDIUM, Align::Left, DIM);
            self.buttons_right(x + cw - 10.0, y + 11.0, &[("Delete", None, Act::WsDelete(i), Style::Danger), ("Open", Some(ic::OPEN), Act::WsLaunch(i), Style::Primary)]);
        }
        self.pop_clip();
    }

    pub(in crate::ui) fn automations(&mut self, l: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let x = l + PAD;
        let cw = w - PAD * 2.0;
        self.title(x, "Automations", "your own commands, one click away");
        self.buttons_right(l + w - PAD, TOP - 8.0, &[(if a.auto_form { "Cancel" } else { "New" }, if a.auto_form { None } else { Some(ic::ADD) }, Act::AutoNew, Style::Plain)]);
        let (mut y0, mut vh) = (TOP + 26.0, h - TOP - 38.0);
        if a.auto_form {
            self.field([x, y0, cw * 0.32, 34.0], Field::AutoName, "Name", ic::BOLT, Act::AutoField(0), CYAN, false);
            self.field([x + cw * 0.32 + 8.0, y0, cw * 0.68 - 8.0, 34.0], Field::AutoCmd, "Program and arguments, e.g.  git -C C:\\code\\app pull", ic::CODE, Act::AutoField(1), CYAN, false);
            g.text("Runs the program directly (no shell), hidden, in your home folder. You see its exit code and last line.", x, y0 + 40.0, cw - 90.0, 18.0, 11.0, MEDIUM, Align::Left, FAINT);
            self.buttons_right(x + cw, y0 + 38.0, &[("Save", Some(ic::CHECK), Act::AutoSave, Style::Primary)]);
            y0 += 70.0;
            vh -= 70.0;
        }
        let list = &a.store.automations;
        if list.is_empty() {
            if !a.auto_form {
                self.empty(l, y0, w, vh, ic::BOLT, "No automations yet", "Save a command you run often (a backup, a build, a sync) and run it from here", Some(("New automation", Act::AutoNew)));
            }
            return;
        }
        let now = now_ms();
        let stride = 52.0;
        let off = self.scroll(Page::Automations, vh, list.len() as f32 * stride - 4.0);
        self.push_clip([x - 4.0, y0, cw + 8.0, vh]);
        for (i, au) in list.iter().enumerate() {
            let y = y0 + i as f32 * stride - off;
            if y + 48.0 < y0 || y > y0 + vh {
                continue;
            }
            self.row_bg([x, y, cw, 48.0], None, false);
            let running = a.runs.iter().find(|r| r.tag == Tag::Automation(i));
            g.icon(ic::BOLT, x + 22.0, y + 24.0, 14.0, if running.is_some() { CYAN } else { WHITE });
            g.text(&au.name, x + 44.0, y + 4.0, cw - 250.0, 20.0, 13.5, SEMIBOLD, Align::Left, WHITE);
            let (line, c) = match (running, a.auto_last.get(&i)) {
                (Some(r), _) => (format!("Running · {}", mmss(r.started.elapsed().as_millis() as i64)), CYAN),
                (None, Some((ok, msg, at))) => (format!("{} {} · {}", if *ok { "✓" } else { "✗" }, msg, ago(*at, now)), if *ok { GREEN } else { RED }),
                (None, None) => (au.command.clone(), FAINT),
            };
            g.text(&line, x + 44.0, y + 24.0, cw - 250.0, 18.0, 11.5, MEDIUM, Align::Left, c);
            if running.is_some() {
                self.buttons_right(x + cw - 10.0, y + 11.0, &[("Stop", Some(ic::STOP), Act::AutoStop(i), Style::Danger)]);
            } else {
                self.buttons_right(x + cw - 10.0, y + 11.0, &[("Delete", None, Act::AutoDelete(i), Style::Danger), ("Run", Some(ic::PLAY), Act::AutoRun(i), Style::Primary)]);
            }
        }
        self.pop_clip();
    }

    pub(in crate::ui) fn packages(&mut self, l: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let x = l + PAD;
        let cw = w - PAD * 2.0;
        let p = &a.pkgs;
        self.title(x, "Packages", "WinGet");
        let (y0, vh) = (TOP + 26.0, h - TOP - 38.0);
        match p.available {
            None => return self.empty(l, y0, w, vh, ic::PACKAGE, "Checking for WinGet…", "", None),
            Some(false) => return self.empty(l, y0, w, vh, ic::PACKAGE, "WinGet isn't available", "Install “App Installer” from the Microsoft Store to manage apps from here", None),
            Some(true) => {}
        }
        let seg = [("Updates", Act::PkgTab(0)), ("Search", Act::PkgTab(1))];
        let sw = g.measure("Updates", 12.0, SEMIBOLD) + g.measure("Search", 12.0, SEMIBOLD) + 48.0;
        let busy_list = a.runs.iter().any(|r| matches!(r.tag, Tag::WingetUpdates | Tag::WingetSearch(_)));
        let installing = a.runs.iter().find(|r| matches!(r.tag, Tag::WingetInstall { .. }));
        let mut right = l + w - PAD;
        if p.tab == 0 && !busy_list {
            right = self.buttons_right(right, TOP - 8.0, &[("Check", Some(ic::REFRESH), Act::PkgRefresh, Style::Plain)]) - 8.0;
        }
        self.segmented(right - sw, TOP - 9.0, &seg, p.tab as usize);
        let (mut y, mut vh) = (y0, vh);
        if p.tab == 1 {
            self.field([x, y, cw, 34.0], Field::PkgSearch, "Search packages and press Enter", ic::SEARCH, Act::PkgSearch, BLUE, false);
            y += 42.0;
            vh -= 42.0;
        }
        if let Some(r) = installing {
            g.fill_rrect(x, y, cw, 36.0, 12.0, with_alpha(CYAN, 0.1));
            g.icon(ic::PACKAGE, x + 20.0, y + 18.0, 13.0, CYAN);
            g.text(&format!("Installing {}…", r.label), x + 40.0, y, cw - 200.0, 36.0, 12.5, SEMIBOLD, Align::Left, WHITE);
            sweep(a, g, x + cw - 150.0, y + 16.0, 136.0, 4.0, CYAN);
            y += 42.0;
            vh -= 42.0;
        }
        let rows: &[crate::runner::Pkg] = if p.tab == 0 { p.updates.as_deref().unwrap_or(&[]) } else { &p.results };
        if busy_list {
            return self.empty(x, y, cw, vh, ic::REFRESH, if p.tab == 0 { "Checking for updates…" } else { "Searching…" }, "WinGet can take a few seconds", None);
        }
        if let Some(e) = &p.error {
            return self.empty(x, y, cw, vh, ic::WARNING, e, "", None);
        }
        if rows.is_empty() {
            let (t, s) = if p.tab == 0 { if p.updates.is_some() { ("Everything is up to date", "") } else { ("Check for updates", "Lists apps WinGet can update") } } else { ("Find an app to install", "Type a name, like 7zip or VLC") };
            return self.empty(x, y, cw, vh, ic::PACKAGE, t, s, None);
        }
        let stride = 46.0;
        let off = self.scroll(Page::Packages, vh, rows.len() as f32 * stride - 4.0);
        self.push_clip([x - 4.0, y, cw + 8.0, vh]);
        for (i, r) in rows.iter().enumerate() {
            let ry = y + i as f32 * stride - off;
            if ry + 42.0 < y || ry > y + vh {
                continue;
            }
            self.row_bg([x, ry, cw, 42.0], None, false);
            g.text(&r.name, x + 14.0, ry + 3.0, cw - 230.0, 20.0, 13.0, SEMIBOLD, Align::Left, WHITE);
            let ver = if p.tab == 0 { format!("{} → {}", r.version, r.available) } else { r.version.clone() };
            g.text(&format!("{} · {ver}", r.id), x + 14.0, ry + 22.0, cw - 230.0, 18.0, 11.0, MEDIUM, Align::Left, DIM);
            self.buttons_right(x + cw - 10.0, ry + 8.0, &[(if p.tab == 0 { "Update" } else { "Install" }, None, Act::PkgInstall(i), Style::Primary)]);
        }
        self.pop_clip();
    }

    pub(in crate::ui) fn integrations(&mut self, l: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let x = l + PAD;
        let cw = w - PAD * 2.0;
        self.title(x, "Integrations", "what Islet is connected to");
        let s = &a.store.settings;
        let keys = a.providers_with_keys();
        let notif_live = crate::notify::LIVE.load(std::sync::atomic::Ordering::Relaxed);
        // (icon, name, state, ok, settings section)
        let rows: Vec<(char, &str, String, bool, Option<u8>)> = vec![
            (ic::MUSIC, "Media sessions", if a.media.is_some() { "Connected · something is playing".into() } else { "Ready · any player Windows knows about".into() }, true, None),
            (ic::LYRICS, "Lyrics · LRCLIB", if s.lyrics { "On · sends artist, title and length only".into() } else { "Off".into() }, s.lyrics, Some(SEC_MUSIC)),
            (ic::BELL, "Windows notifications", if !s.notifications { "Off".into() } else if notif_live { "Connected".into() } else { "Needs notification access in Windows Settings".into() }, s.notifications && notif_live, Some(SEC_NOTIFY)),
            (ic::CALENDAR, "Calendar · iCal", if s.ics_url.is_empty() { "Not connected".into() } else if a.cal_status.is_empty() { "Connected".into() } else { a.cal_status.clone() }, !s.ics_url.is_empty(), Some(SEC_CALENDAR)),
            (ic::PHONE, "Quick Share · Android", if a.qs_on { "On".into() } else { "Off".into() }, a.qs_on, Some(SEC_PHONE)),
            (ic::TRANSFER, "LocalSend", if a.ls_on { format!("On · {} found", a.ls_devices.len()) } else { "Off".into() }, a.ls_on, Some(SEC_PHONE)),
            (ic::LINK, "Android link", if a.kde_on { format!("On · {} paired", s.kde_paired.len()) } else { "Off".into() }, a.kde_on, Some(SEC_PHONE)),
            (ic::FOLDER, "iPhone folder · SMB", if s.smb_on { "Set up".into() } else { "Not set up".into() }, s.smb_on, Some(SEC_PHONE)),
            (ic::SPARKLE, "AI · Gemini, ChatGPT, Claude", if keys.is_empty() { "No key · math and currency still work".into() } else { format!("Keys for {}", keys.iter().map(|p| p.name()).collect::<Vec<_>>().join(", ")) }, !keys.is_empty(), Some(SEC_ASK)),
            (ic::PACKAGE, "WinGet", match a.pkgs.available { Some(true) => "Available".into(), Some(false) => "Not installed".into(), None => "Checked when you open Packages".into() }, a.pkgs.available == Some(true), None),
            (ic::SHIELD, "Plugins", "None: Islet never runs downloaded code".into(), true, None),
        ];
        let (y0, vh, stride) = (TOP + 26.0, h - TOP - 38.0, 44.0);
        let off = self.scroll(Page::Integrations, vh, rows.len() as f32 * stride - 4.0);
        self.push_clip([x - 4.0, y0, cw + 8.0, vh]);
        for (i, (glyph, name, state, ok, sec)) in rows.iter().enumerate() {
            let y = y0 + i as f32 * stride - off;
            if y + 40.0 < y0 || y > y0 + vh {
                continue;
            }
            self.row_bg([x, y, cw, 40.0], None, false);
            g.icon(*glyph, x + 20.0, y + 20.0, 13.0, if *ok { WHITE } else { DIM });
            g.text(name, x + 40.0, y, 230.0, 40.0, 13.0, SEMIBOLD, Align::Left, WHITE);
            g.circle(x + 282.0, y + 20.0, 3.0, if *ok { GREEN } else { FAINT });
            g.text(state, x + 292.0, y, cw - 292.0 - if sec.is_some() { 96.0 } else { 12.0 }, 40.0, 11.5, MEDIUM, Align::Left, DIM);
            if let Some(s) = sec {
                self.buttons_right(x + cw - 8.0, y + 7.0, &[("Settings", None, Act::SettingsAt(*s), Style::Plain)]);
            }
        }
        self.pop_clip();
        self.scrollbar(x + cw + 6.0, y0, vh, off, rows.len() as f32 * stride - 4.0);
    }
}
