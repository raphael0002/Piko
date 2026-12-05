//! Universal Share: one place for every way this PC talks to phones (Quick Share for Android,
//! LocalSend, the Android link, the phone browser, the iPhone Files folder and Shortcuts), the
//! transfers they run, and the prompts they raise (incoming request, phone picker, pairing).
//! The protocols themselves live in `quickshare/`, `localsend.rs`, `kdeconnect.rs`, `share.rs`
//! and `smb.rs`; this only shows their real state.

use super::super::*;
use crate::settings::SEC_PHONE;

/// Status dot + text for a row.
fn status(on: bool) -> Rgba {
    if on { GREEN } else { FAINT }
}

impl Ui<'_> {
    pub(in crate::ui) fn share(&mut self, l: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let x = l + PAD;
        let cw = w - PAD * 2.0;
        self.title(x, "Share", "");
        let labels = ["Nearby", "Transfers", "iPhone"];
        let seg: Vec<(&str, Act)> = labels.iter().enumerate().map(|(i, l)| (*l, Act::ShareTab(i as u8))).collect();
        let sw = labels.iter().map(|s| g.measure(s, 12.0, SEMIBOLD) + 22.0).sum::<f32>() + 4.0;
        self.segmented(l + w - PAD - sw, TOP - 9.0, &seg, a.share_tab as usize);
        let (y0, vh) = (TOP + 28.0, h - TOP - 40.0);
        match a.share_tab {
            1 => self.share_transfers(x, cw, y0, vh),
            2 => self.share_iphone(x, cw, y0),
            _ => self.share_nearby(x, cw, y0),
        }
    }

    /// One way of sharing: icon, name, its real status, and what you can do.
    #[allow(clippy::too_many_arguments)]
    fn share_row(&mut self, x: f32, y: f32, cw: f32, glyph: char, name: &str, state: &str, on: bool, actions: &[(&str, Option<char>, Act, Style)]) {
        let g = self.g;
        g.fill_rrect(x, y, cw, 46.0, 14.0, hex(0xFFFFFF, 0.05));
        g.icon(glyph, x + 22.0, y + 23.0, 15.0, if on { BLUE } else { DIM });
        g.text(name, x + 44.0, y + 5.0, cw * 0.5, 20.0, 13.5, SEMIBOLD, Align::Left, WHITE);
        g.circle(x + 48.0, y + 33.0, 3.0, status(on));
        g.text(state, x + 56.0, y + 24.0, cw - 300.0, 18.0, 11.5, MEDIUM, Align::Left, DIM);
        self.buttons_right(x + cw - 10.0, y + 10.0, actions);
    }

    fn share_nearby(&mut self, x: f32, cw: f32, y0: f32) {
        let a = self.a;
        let s = &a.store.settings;
        // Quick Share (Android, no app).
        let qs_state = if !a.qs_on {
            "Off".to_string()
        } else if !s.qs_visible {
            "Hidden: phones can't see this PC".into()
        } else if crate::quickshare::hidden_by_public() {
            "Hidden on this network (Windows calls it Public)".into()
        } else {
            "Visible to nearby Android phones · every transfer asks first".into()
        };
        let qs_actions: Vec<(&str, Option<char>, Act, Style)> = if a.qs_on {
            vec![(if s.qs_visible { "Hide" } else { "Show" }, None, Act::QsVisible, Style::Plain), ("Send files…", Some(ic::UPLOAD), Act::ShareSend, Style::Primary)]
        } else {
            vec![("Turn on", None, Act::SettingsAt(SEC_PHONE), Style::Primary)]
        };
        self.share_row(x, y0, cw, ic::PHONE, "Quick Share · Android", &qs_state, a.qs_on && s.qs_visible, &qs_actions);
        // LocalSend (app on Android / iPhone).
        let ls_state = if !a.ls_on {
            "Off · needs the free LocalSend app on the phone".to_string()
        } else if a.ls_devices.is_empty() {
            "On · open LocalSend on the phone (same Wi-Fi)".into()
        } else {
            format!("Found {}", a.ls_devices.iter().map(|d| d.alias.as_str()).collect::<Vec<_>>().join(", "))
        };
        self.share_row(x, y0 + 54.0, cw, ic::TRANSFER, "LocalSend", &ls_state, a.ls_on, &[("Settings", None, Act::SettingsAt(SEC_PHONE), Style::Plain)]);
        // Android link (Islet Companion / KDE Connect).
        let paired = &s.kde_paired;
        let kde_state = if !a.kde_on {
            "Off · clipboard, notifications and files with Islet Companion".to_string()
        } else if paired.is_empty() {
            "On · no phone paired yet".into()
        } else {
            paired.iter().map(|p| format!("{}{}", p[1], if a.kde_phones.iter().any(|c| c.id == p[0]) { " (connected)" } else { "" })).collect::<Vec<_>>().join(", ")
        };
        self.share_row(x, y0 + 108.0, cw, ic::LINK, "Android link", &kde_state, a.kde_on && !paired.is_empty(), &[("Settings", None, Act::SettingsAt(SEC_PHONE), Style::Plain)]);
        // Phone browser (QR, no app).
        let web_state = match &a.share_url {
            Some(u) => format!("Serving on {} · scan the QR on the Shelf", u.trim_start_matches("http://").split('/').next().unwrap_or("")),
            None => "Off · shelf and clipboard in any phone's browser".into(),
        };
        let web_label = if a.share_url.is_some() { "Stop" } else { "Start" };
        let web_act = if a.share_url.is_some() { Act::PhoneStop } else { Act::Phone };
        self.share_row(x, y0 + 162.0, cw, ic::SHARE, "Phone browser", &web_state, a.share_url.is_some(), &[(web_label, None, web_act, Style::Plain)]);
    }

    fn share_transfers(&mut self, x: f32, cw: f32, y0: f32, vh: f32) {
        let (a, g) = (self.a, self.g);
        if a.xfers.is_empty() && a.xfer_log.is_empty() {
            return self.empty(x, y0, cw, vh, ic::TRANSFER, "No transfers yet", "On Android: Share → Quick Share → this PC. Received files land on the shelf.", None);
        }
        let now = now_ms();
        let rows = a.xfers.len() + a.xfer_log.len();
        let stride = 50.0;
        let off = self.scroll(Page::Share, vh, rows as f32 * stride - 4.0);
        self.push_clip([x - 4.0, y0, cw + 8.0, vh]);
        for (i, t) in a.xfers.iter().enumerate() {
            let y = y0 + i as f32 * stride - off;
            g.fill_rrect(x, y, cw, 46.0, 12.0, hex(0xFFFFFF, 0.06));
            g.icon(if t.out { ic::UPLOAD } else { ic::DOWNLOAD }, x + 20.0, y + 23.0, 15.0, BLUE);
            let cancel = t.id != crate::app::LS_XFER;
            let tw = cw - if cancel { 128.0 } else { 52.0 };
            g.text(&format!("{} {}", if t.out { "To" } else { "From" }, t.peer), x + 40.0, y + 5.0, tw, 20.0, 13.5, SEMIBOLD, Align::Left, WHITE);
            let frac = if t.total > 0 { (t.done as f32 / t.total as f32).clamp(0.0, 1.0) } else { 0.0 };
            self.bar(x + 40.0, y + 31.0, tw, frac, BLUE);
            g.text(&format!("{} of {}", fmt_size(t.done), fmt_size(t.total)), x + 40.0, y + 5.0, tw, 20.0, 11.5, MEDIUM, Align::Right, DIM);
            if cancel {
                self.button(x + cw - 76.0, y + 10.0, "Cancel", None, Act::XferCancel(i as u8), Style::Plain);
            }
        }
        for (j, t) in a.xfer_log.iter().enumerate() {
            let y = y0 + (a.xfers.len() + j) as f32 * stride - off;
            if y + 46.0 < y0 || y > y0 + vh {
                continue;
            }
            g.fill_rrect(x, y, cw, 46.0, 12.0, hex(0xFFFFFF, 0.035));
            g.icon(if t.ok { ic::CHECK } else { ic::ERROR }, x + 20.0, y + 23.0, 14.0, if t.ok { GREEN } else { RED });
            g.text(&format!("{} {}", if t.out { "To" } else { "From" }, t.peer), x + 40.0, y + 5.0, cw - 160.0, 20.0, 13.0, SEMIBOLD, Align::Left, WHITE);
            g.text(&t.detail, x + 40.0, y + 24.0, cw - 160.0, 18.0, 11.5, MEDIUM, Align::Left, if t.ok { DIM } else { RED });
            g.text(&ago(t.at, now), x + cw - 120.0, y, 108.0, 46.0, 11.5, MEDIUM, Align::Right, FAINT);
        }
        self.pop_clip();
    }

    fn share_iphone(&mut self, x: f32, cw: f32, y0: f32) {
        let (a, g) = (self.a, self.g);
        let s = &a.store.settings;
        g.fill_rrect(x, y0, cw, 128.0, 16.0, hex(0xFFFFFF, 0.05));
        g.icon(ic::FOLDER, x + 22.0, y0 + 24.0, 15.0, if s.smb_on { BLUE } else { DIM });
        g.text("iPhone folder · Files app, no app to install", x + 44.0, y0 + 12.0, cw - 60.0, 22.0, 13.5, SEMIBOLD, Align::Left, WHITE);
        if s.smb_on {
            let ip = crate::share::lan_ip().map_or_else(|| "this-pc".to_string(), |i| i.to_string());
            let steps = [
                format!("1  On the iPhone: Files → Browse → ⋯ → Connect to Server → smb://{ip}"),
                format!("2  Registered user · name {} · the password below", crate::smb::USER),
                "3  Inbox → lands on this shelf.  Outbox ← right-click a shelf file → Put in iPhone folder".to_string(),
            ];
            for (i, t) in steps.iter().enumerate() {
                g.text(t, x + 44.0, y0 + 38.0 + i as f32 * 20.0, cw - 60.0, 20.0, 12.0, MEDIUM, Align::Left, DIM);
            }
            self.buttons_right(x + cw - 12.0, y0 + 92.0, &[("Open Inbox", Some(ic::FOLDER_OPEN), Act::OpenFolder(2), Style::Plain), ("Copy password", Some(ic::COPY), Act::SmbCopy, Style::Primary)]);
        } else {
            g.text("The iPhone's Files app connects to this PC: put files in Inbox and they land on the shelf.", x + 44.0, y0 + 38.0, cw - 60.0, 20.0, 12.0, MEDIUM, Align::Left, DIM);
            g.text("Setting it up asks for administrator once (a share only it can reach, encrypted).", x + 44.0, y0 + 58.0, cw - 60.0, 20.0, 12.0, MEDIUM, Align::Left, DIM);
            self.buttons_right(x + cw - 12.0, y0 + 92.0, &[("Set up in Settings", None, Act::SettingsAt(SEC_PHONE), Style::Primary)]);
        }
        let sy = y0 + 138.0;
        g.fill_rrect(x, sy, cw, 46.0, 14.0, hex(0xFFFFFF, 0.05));
        g.icon(ic::BOLT, x + 22.0, sy + 23.0, 14.0, if a.share_url.is_some() { BLUE } else { DIM });
        g.text("iPhone Shortcuts", x + 44.0, sy + 5.0, cw - 200.0, 20.0, 13.5, SEMIBOLD, Align::Left, WHITE);
        let sub = if a.share_url.is_some() { "Send to PC, Send / Get Clipboard, Get Files · see the README" } else { "Needs Phone browser sharing on (Nearby tab)" };
        g.text(sub, x + 44.0, sy + 24.0, cw - 200.0, 18.0, 11.5, MEDIUM, Align::Left, DIM);
        if a.share_url.is_some() {
            self.buttons_right(x + cw - 10.0, sy + 10.0, &[("Copy setup", Some(ic::COPY), Act::ShortcutsCopy, Style::Plain)]);
        }
    }

    pub(in crate::ui) fn incoming(&mut self, l: f32, w: f32) {
        let (a, g) = (self.a, self.g);
        let (x, cw) = (l + PAD, w - PAD * 2.0);
        if let Some(q) = &a.qs_incoming {
            // Quick Share: no "always accept" (senders can't be verified); the code must match the phone's.
            g.icon(ic::PHONE, x + 12.0, TOP + 12.0, 18.0, BLUE);
            g.text(&format!("{} wants to send you", q.from), x + 32.0, TOP, cw - 32.0, 24.0, 15.0, SEMIBOLD, Align::Left, WHITE);
            let mut lines: Vec<String> = Vec::new();
            if let Some(t) = q.texts.first() {
                lines.push(format!("“{}”", t.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(90).collect::<String>()));
            }
            for (name, size) in q.files.iter().take(3) {
                lines.push(format!("{name}  ·  {}", fmt_size(*size)));
            }
            if q.files.len() > 3 {
                lines.push(format!("and {} more", q.files.len() - 3));
            }
            let n = lines.len().min(4);
            for (i, line) in lines.iter().take(4).enumerate() {
                g.text(line, x + 32.0, TOP + 28.0 + i as f32 * 19.0, cw - 32.0, 19.0, 13.0, REGULAR, Align::Left, DIM);
            }
            g.text(&format!("Code {}  ·  check it matches the phone", q.pin), x + 32.0, TOP + 28.0 + n as f32 * 19.0, cw - 32.0, 19.0, 13.0, SEMIBOLD, Align::Left, BLUE);
            let by = TOP + 42.0 + a.incoming_lines() as f32 * 19.0;
            let mut bx = x + cw;
            for (ok, label) in [(true, "Accept"), (false, "Decline")] {
                let bw = g.measure(label, 14.0, SEMIBOLD) + 32.0;
                bx -= bw;
                self.pill([bx, by, bw, 34.0], label, Act::QsDecide(ok), if ok { BLUE } else { hex(0xFFFFFF, 0.1) }, WHITE);
                bx -= 8.0;
            }
            return;
        }
        let Some((_, alias, _, files, text)) = &a.ls_incoming else {
            // An Android phone asks to pair (KDE Connect).
            let Some((_, name)) = &a.kde_pair else { return };
            g.icon(ic::PHONE, x + 12.0, TOP + 12.0, 18.0, BLUE);
            g.text(&format!("Pair with {name}?"), x + 32.0, TOP, cw - 32.0, 24.0, 15.0, SEMIBOLD, Align::Left, WHITE);
            g.text("Clipboard syncs both ways, notifications, files", x + 32.0, TOP + 28.0, cw - 32.0, 19.0, 13.0, REGULAR, Align::Left, DIM);
            let by = TOP + 61.0;
            let mut bx = x + cw;
            for (ok, label) in [(true, "Pair"), (false, "Decline")] {
                let bw = g.measure(label, 14.0, SEMIBOLD) + 36.0;
                bx -= bw;
                self.pill([bx, by, bw, 34.0], label, Act::KdePair(ok), if ok { BLUE } else { hex(0xFFFFFF, 0.1) }, WHITE);
                bx -= 8.0;
            }
            return;
        };
        g.icon(ic::PHONE, x + 12.0, TOP + 12.0, 18.0, BLUE);
        g.text(&format!("{alias} wants to send you"), x + 32.0, TOP, cw - 32.0, 24.0, 15.0, SEMIBOLD, Align::Left, WHITE);
        let mut lines: Vec<String> = Vec::new();
        if let Some(t) = text {
            lines.push(format!("“{}”", t.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(90).collect::<String>()));
        }
        for (name, size) in files.iter().take(3) {
            lines.push(format!("{name}  ·  {}", fmt_size(*size)));
        }
        if files.len() > 3 {
            lines.push(format!("and {} more", files.len() - 3));
        }
        for (i, line) in lines.iter().take(4).enumerate() {
            g.text(line, x + 32.0, TOP + 28.0 + i as f32 * 19.0, cw - 32.0, 19.0, 13.0, REGULAR, Align::Left, DIM);
        }
        // Decline · Always accept · Accept, right-aligned
        let by = TOP + 42.0 + a.incoming_lines() as f32 * 19.0;
        let mut bx = x + cw;
        for (d, label) in [(1u8, "Accept"), (2, "Always accept"), (0, "Decline")] {
            let bw = g.measure(label, 14.0, SEMIBOLD) + 32.0;
            bx -= bw;
            let fill = if d == 1 { BLUE } else { hex(0xFFFFFF, 0.1) };
            self.pill([bx, by, bw, 34.0], label, Act::LsDecide(d), fill, WHITE);
            bx -= 8.0;
        }
    }

    /// Quick Share picker: Android phones nearby, found while this page is open.
    pub(in crate::ui) fn send_to(&mut self, l: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let (x, cw) = (l + PAD, w - PAD * 2.0);
        g.text("Send with Quick Share", x, TOP - 4.0, cw - 70.0, 24.0, 15.0, SEMIBOLD, Align::Left, WHITE);
        self.text_button([x + cw - 64.0, TOP - 2.0, 64.0, 22.0], "Cancel", Act::Close);
        if a.qs_devices.is_empty() {
            // looking: three breathing dots, and what to do on the phone
            let t = clock();
            for i in 0..3 {
                let p = ((t * 3.0 - i as f32 * 0.35).sin() * 0.5 + 0.5).powf(2.0);
                g.circle(x + 6.0 + i as f32 * 12.0, TOP + 40.0, 3.4, hex(0xFFFFFF, 0.3 + 0.6 * p));
            }
            g.text("Looking for phones…", x + 46.0, TOP + 30.0, cw - 46.0, 20.0, 13.5, MEDIUM, Align::Left, DIM);
            g.text("On the phone: Quick Share → Receive (or visible to everyone). Same Wi-Fi, Bluetooth on.", x, TOP + 54.0, cw, h - TOP - 60.0, 11.5, REGULAR, Align::Left, FAINT);
            return;
        }
        for (i, d) in a.qs_devices.iter().take(4).enumerate() {
            let y = TOP + 28.0 + i as f32 * 44.0;
            let r = [x, y, cw, 38.0];
            let (hover, _) = self.fb(Act::QsSend(i as u8));
            g.fill_rrect(r[0], r[1], r[2], r[3], 12.0, hex(0xFFFFFF, 0.06 + 0.06 * hover));
            g.icon(ic::PHONE, x + 20.0, y + 19.0, 16.0, BLUE);
            g.text(&d.name, x + 40.0, y, cw - 52.0, 38.0, 14.0, SEMIBOLD, Align::Left, WHITE);
            self.hit(r, Act::QsSend(i as u8));
        }
    }

    /// Islet Companion pairing: the QR (Play Store link with the pairing secret) and how-to.
    pub(in crate::ui) fn pair(&mut self, l: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let (x, cw) = (l + PAD, w - PAD * 2.0);
        let side = h - TOP - 14.0;
        let Some(qr) = &a.pair_qr else {
            g.text("Couldn't make a pairing code: no network?", x, TOP + 10.0, cw, 20.0, 14.0, SEMIBOLD, Align::Left, WHITE);
            return;
        };
        let (qx, full) = draw_qr(g, a.scale, qr, x, TOP + side / 2.0 - 4.0, side);
        let tx = qx + full + 20.0;
        let tw = x + cw - tx;
        g.text("Pair your Android phone", tx, TOP + 4.0, tw, 22.0, 16.0, SEMIBOLD, Align::Left, WHITE);
        let steps = [
            "1  Scan with the phone's camera",
            "2  Install Islet Companion from Google Play",
            "3  Open it: it connects by itself",
        ];
        for (i, s) in steps.iter().enumerate() {
            g.text(s, tx, TOP + 36.0 + i as f32 * 22.0, tw, 20.0, 13.0, MEDIUM, Align::Left, DIM);
        }
        g.text("Already installed? Tap Scan in the app. Same Wi-Fi as this PC.", tx, TOP + 110.0, tw, 34.0, 11.5, REGULAR, Align::Left, FAINT);
        self.text_button([tx - 6.0, TOP + side - 26.0, 64.0, 22.0], "Done", Act::Close);
    }

}
