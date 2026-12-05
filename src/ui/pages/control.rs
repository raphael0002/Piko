//! Control center: radios, brightness and volume, quick actions, and sub-views for Wi-Fi,
//! Bluetooth, hidden tray icons and the per-app sound mixer.

use super::super::*;

/// Frosted tile: a soft translucent fill and a hairline light along the top edge, like the
/// glass cards of iOS Control Center.
fn glass_tile(g: &Gfx, x: f32, y: f32, w: f32, h: f32, r: f32) {
    g.fill_rrect(x, y, w, h, r, hex(0xFFFFFF, 0.085));
    g.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, r, 1.0, hex(0xFFFFFF, 0.07));
}

impl Ui<'_> {
    /// macOS-style Control Center: a connectivity module (toggle + live status per row), titled
    /// Display and Sound modules with wide sliders, and four small modules along the bottom.
    pub(in crate::ui) fn panel(&mut self, l: f32, w: f32) {
        match self.a.panel_view {
            1 => return self.panel_wifi(l, w),
            2 => return self.panel_bt(l, w),
            3 => return self.panel_tray(l, w),
            4 => return self.panel_mixer(l, w),
            _ => {}
        }
        let (a, g) = (self.a, self.g);
        let (x, cw) = (l + PAD, w - PAD * 2.0);
        let top = PANEL_TOP;
        let gap = PANEL_GAP;
        let body = PANEL_BODY_H;
        // ---- connectivity module: four rows ----
        let bw = 212.0;
        glass_tile(g, x, top, bw, body, 20.0);
        let on_off = |v: Option<bool>| match v {
            Some(true) => "On".to_string(),
            Some(false) => "Off".to_string(),
            None => "Unavailable".to_string(),
        };
        let ssid = a.wifi.as_ref().and_then(|r| r.as_ref().ok()).and_then(|l| l.iter().find(|n| n.connected)).map(|n| n.ssid.clone());
        let bt_dev = a.bt.iter().find(|d| d.connected).map(|d| d.name.clone());
        let mic = match a.mic_muted {
            Some(true) => "Muted".to_string(),
            Some(false) => "On".to_string(),
            None => "Unavailable".to_string(),
        };
        let rows: [(u8, char, &str, Option<bool>, String, Option<u8>); 4] = [
            (0, ic::WIFI, "Wi-Fi", a.radios.wifi, if a.radios.wifi == Some(true) { ssid.unwrap_or_else(|| "On".into()) } else { on_off(a.radios.wifi) }, Some(1)),
            (1, ic::BLUETOOTH, "Bluetooth", a.radios.bluetooth, if a.radios.bluetooth == Some(true) { bt_dev.unwrap_or_else(|| "On".into()) } else { on_off(a.radios.bluetooth) }, Some(2)),
            (2, if a.mic_muted == Some(true) { ic::MIC_OFF } else { ic::MIC }, "Microphone", a.mic_muted.map(|m| !m), mic, None),
            (3, ic::SUN, "Stay awake", Some(a.awake), if a.awake { "Screen stays on".into() } else { "Off".into() }, None),
        ];
        // Equal 12 DIP padding on all four sides; the four rows spread evenly between.
        let (pad, rad) = (12.0, 13.0);
        let pitch = (body - 2.0 * pad - 2.0 * rad) / 3.0;
        let rh = pitch;
        for (i, (n, glyph, title, on, status, list)) in rows.iter().enumerate() {
            let (cx, cy) = (x + pad + rad, top + pad + rad + i as f32 * pitch);
            let ry = cy - rh / 2.0;
            let act = Act::Quick(*n);
            let (hv, pr) = self.fb(act);
            let active = on.unwrap_or(false);
            let fill = if on.is_none() { hex(0xFFFFFF, 0.06) } else if active { BLUE } else { hex(0xFFFFFF, 0.13 + 0.07 * hv) };
            scaled(g, 1.0 - 0.1 * pr, cx, cy, || {
                g.circle(cx, cy, rad, fill);
                g.icon(*glyph, cx, cy, 13.0, if on.is_none() { FAINT } else { WHITE });
            });
            if on.is_some() {
                self.hit([cx - 17.0, cy - 17.0, 34.0, 34.0], act);
            }
            // The name opens the list where there is one (macOS: the chevron), else toggles.
            let tx = cx + rad + 10.0;
            let tw = x + bw - pad - tx;
            let tact = list.map(Act::PanelView).unwrap_or(act);
            let th = a.hov(tact);
            g.text(title, tx, cy - 16.0, tw, 17.0, 12.5, SEMIBOLD, Align::Left, if on.is_none() { FAINT } else { WHITE });
            g.text(status, tx, cy + 1.0, tw - 14.0, 15.0, 11.0, MEDIUM, Align::Left, if active { DIM } else { FAINT });
            if list.is_some() {
                g.icon(ic::FORWARD, x + bw - pad - 4.0, cy, 9.0, mix(FAINT, WHITE, th));
            }
            if on.is_some() || list.is_some() {
                self.hit([tx, ry + 2.0, x + bw - tx, rh - 4.0], tact);
            }
        }
        // ---- Display and Sound modules ----
        let sx = x + bw + gap;
        let sw = cw - bw - gap;
        let mh = (body - 34.0 - gap * 2.0) / 2.0;
        let vol = a.volume_level();
        for (k, (title, glyph, v)) in [("Display", brightness_icon(a.brightness), a.brightness), ("Sound", volume_icon(vol, a.muted), vol)].into_iter().enumerate() {
            let my = top + k as f32 * (mh + gap);
            glass_tile(g, sx, my, sw, mh, 16.0);
            g.text(title, sx + 14.0, my + 5.0, sw - 80.0, 18.0, 11.5, SEMIBOLD, Align::Left, DIM);
            g.text(&format!("{}%", (v * 100.0).round() as i32), sx + sw - 70.0, my + 5.0, 56.0, 18.0, 11.5, SEMIBOLD, Align::Right, FAINT);
            let act = Act::QSlider(k as u8);
            let (hv, pr) = self.fb(act);
            let (tx, tw) = (sx + 12.0, sw - 24.0);
            let th = 18.0 + 2.0 * pr;
            let ty = my + mh - 8.0 - 18.0 - pr;
            g.fill_rrect(tx, ty, tw, th, th / 2.0, hex(0xFFFFFF, 0.12 + 0.03 * hv));
            // Fill never narrower than its round cap, with the glyph riding inside it.
            let filled = (tw * v.clamp(0.0, 1.0)).max(th);
            g.fill_rrect(tx, ty, filled, th, th / 2.0, hex(0xF5F5FA, 0.94));
            g.icon(glyph, tx + 12.0, ty + th / 2.0, 11.0, hex(0x15151D, 0.8));
            self.hit([tx, my + 18.0, tw, mh - 18.0], act);
        }
        // ---- small modules ----
        let ty = top + body - 34.0;
        let th = 34.0;
        let tiles = [
            (Act::Quick(4), ic::DARK, "Dark mode", a.dark),
            (Act::PanelView(4), ic::SPEAKER, "Sound", false),
            (Act::Quick(5), ic::SCISSORS, "Snip", false),
            (Act::PanelView(3), ic::TRAY, "Tray", false),
        ];
        let n = tiles.len() as f32;
        let tw = (sw - gap * (n - 1.0)) / n;
        for (i, (act, glyph, label, on)) in tiles.iter().enumerate() {
            let tx = sx + i as f32 * (tw + gap);
            let (hv, pr) = self.fb(*act);
            scaled(g, 1.0 - 0.06 * pr, tx + tw / 2.0, ty + th / 2.0, || {
                glass_tile(g, tx, ty, tw, th, 12.0);
                if hv > 0.01 {
                    g.fill_rrect(tx, ty, tw, th, 12.0, hex(0xFFFFFF, 0.06 * hv));
                }
                let icx = tx + 18.0;
                g.circle(icx, ty + th / 2.0, 11.0, if *on { BLUE } else { hex(0xFFFFFF, 0.12) });
                g.icon(*glyph, icx, ty + th / 2.0, 11.0, WHITE);
                g.text(label, tx + 34.0, ty, tw - 38.0, th, 11.0, SEMIBOLD, Align::Left, WHITE);
            });
            // Hit area reaches into the gap above and the margin below (44 tall), not the visual.
            self.hit([tx, ty - 4.0, tw, th + 10.0], *act);
        }
    }

    /// Sound: every app playing audio on the default output, each with its own volume.
    fn panel_mixer(&mut self, l: f32, w: f32) {
        let (x, cw) = (l + PAD, w - PAD * 2.0);
        self.panel_head(x, cw, "Sound", None);
        let (a, g) = (self.a, self.g);
        let y0 = TOP + 38.0;
        let vh = 290.0 - y0 - 14.0;
        if a.mixer.is_empty() {
            return self.empty(x, y0, cw, vh, ic::SPEAKER, "No apps are playing sound", "Apps appear here while they have audio open", None);
        }
        let stride = 46.0;
        let off = a.panel_scroll.min((a.mixer.len() as f32 * stride - vh).max(0.0));
        self.push_clip([x - 2.0, y0, cw + 4.0, vh]);
        for (i, m) in a.mixer.iter().enumerate() {
            let y = y0 + i as f32 * stride - off;
            if y + 40.0 < y0 || y > y0 + vh {
                continue;
            }
            g.fill_rrect(x, y, cw, 40.0, 14.0, hex(0xFFFFFF, 0.05));
            let mute = Act::MixMute(i);
            let mc = if m.muted { RED } else { mix(DIM, WHITE, a.hov(mute)) };
            self.round_button(x + 22.0, y + 20.0, 14.0, mute, |g| g.icon(if m.muted { ic::MUTE } else { ic::VOLUME }, x + 22.0, y + 20.0, 13.0, mc));
            g.text(&m.name, x + 44.0, y, 150.0, 40.0, 13.0, SEMIBOLD, Align::Left, WHITE);
            let (bx, bw) = (x + 200.0, cw - 200.0 - 60.0);
            let act = Act::MixVol(i);
            let hv = a.hov(act);
            let v = m.volume.clamp(0.0, 1.0);
            g.fill_rrect(bx, y + 17.0, bw, 6.0, 3.0, hex(0xFFFFFF, 0.14));
            g.fill_rrect(bx, y + 17.0, (bw * v).max(6.0), 6.0, 3.0, if m.muted { FAINT } else { WHITE });
            g.circle(bx + bw * v, y + 20.0, 7.0 + 1.5 * hv, WHITE);
            g.text(&format!("{}%", (v * 100.0).round()), x + cw - 54.0, y, 40.0, 40.0, 12.0, SEMIBOLD, Align::Right, DIM);
            self.hit([bx, y, bw, 40.0], act);
        }
        self.pop_clip();
    }

    fn panel_head(&mut self, x: f32, cw: f32, title: &str, action: Option<(Act, char)>) {
        let (a, g) = (self.a, self.g);
        let top = TOP - 4.0;
        let c = mix(DIM, WHITE, a.hov(Act::PanelView(0)));
        self.round_button(x + 16.0, top + 16.0, 16.0, Act::PanelView(0), |g| g.icon(ic::BACK, x + 16.0, top + 16.0, 13.0, c));
        g.text(title, x + 42.0, top, cw - 120.0, 32.0, 17.0, BOLD, Align::Left, WHITE);
        if a.panel_busy() {
            let t = clock();
            for i in 0..3 {
                let p = if a.anim_ok {
                    ((t * 4.0 - i as f32 * 0.5).sin() * 0.5 + 0.5).powf(2.0)
                } else {
                    0.5
                };
                g.circle(x + cw - 92.0 + i as f32 * 9.0, top + 16.0, 2.6, hex(0xFFFFFF, 0.25 + 0.6 * p));
            }
        }
        if let Some((act, glyph)) = action.filter(|(act, _)| *act != Act::BtScan || !a.bt_busy) {
            let c = mix(DIM, WHITE, a.hov(act));
            self.round_button(x + cw - 52.0, top + 16.0, 16.0, act, |g| g.icon(glyph, x + cw - 52.0, top + 16.0, 13.0, c));
        }
        let c = mix(DIM, WHITE, a.hov(Act::ConnSettings));
        if action.is_some() {
            self.round_button(x + cw - 16.0, top + 16.0, 16.0, Act::ConnSettings, |g| g.icon(ic::SETTINGS, x + cw - 16.0, top + 16.0, 13.0, c));
        }
    }

    /// A list row in a panel sub-view.
    fn panel_row(&mut self, x: f32, y: f32, cw: f32, visible: (f32, f32), act: Act, glyph: char, title: &str, sub: &str, right: &str, highlight: bool) {
        let (hv, pr) = self.fb(act);
        let g = self.g;
        scaled(g, 1.0 - 0.02 * pr, x + cw / 2.0, y + 20.0, || {
            g.fill_rrect(x, y, cw, 40.0, 14.0, hex(0xFFFFFF, if highlight { 0.14 } else { 0.06 + 0.06 * hv }));
            g.icon(glyph, x + 22.0, y + 20.0, 16.0, if highlight { BLUE } else { WHITE });
            g.text(title, x + 44.0, y + if sub.is_empty() { 0.0 } else { 3.0 }, cw - 160.0, if sub.is_empty() { 40.0 } else { 20.0 }, 13.5, SEMIBOLD, Align::Left, WHITE);
            if !sub.is_empty() {
                g.text(sub, x + 44.0, y + 20.0, cw - 160.0, 17.0, 11.5, MEDIUM, Align::Left, DIM);
            }
            g.text(right, x + cw - 150.0, y, 136.0, 40.0, 12.0, SEMIBOLD, Align::Right, if highlight { GREEN } else { FAINT });
        });
        let top = y.max(visible.0);
        let bottom = (y + 40.0).min(visible.1);
        if top < bottom && (!matches!(act, Act::BtDev(_)) || !self.a.bt_busy) {
            self.hit([x, top, cw, bottom - top], act);
        }
    }

    fn panel_wifi(&mut self, l: f32, w: f32) {
        let (x, cw) = (l + PAD, w - PAD * 2.0);
        self.panel_head(x, cw, "Wi-Fi", Some((Act::WifiScan, ic::REFRESH)));
        let a = self.a;
        let g = self.g;
        let y0 = TOP + 38.0;
        let area = 290.0 - y0 - 12.0;
        // Password for a secured network, right in the panel.
        if let Some(ssid) = &a.wifi_pw {
            let fy = y0;
            g.fill_rrect(x, fy, cw, 44.0, 14.0, hex(0xFFFFFF, 0.1));
            g.stroke_rrect(x, fy, cw, 44.0, 14.0, 1.3, with_alpha(BLUE, 0.9));
            g.icon(ic::LOCK, x + 22.0, fy + 22.0, 15.0, DIM);
            let dots: String = "\u{2022}".repeat(a.edit.text.len());
            let shown = if dots.is_empty() { format!("Password for {ssid}") } else { dots };
            g.text(&shown, x + 44.0, fy, cw - 120.0, 44.0, 14.0, MEDIUM, Align::Left, if a.edit.text.is_empty() { FAINT } else { WHITE });
            g.text("Enter to join · Esc", x + cw - 160.0, fy, 146.0, 44.0, 11.5, MEDIUM, Align::Right, FAINT);
            return;
        }
        match &a.wifi {
            None => g.text("Looking for networks…", x, y0, cw, 40.0, 13.0, MEDIUM, Align::Center, FAINT),
            Some(Err(e)) => {
                g.text(e, x + 10.0, y0, cw - 20.0, 60.0, 12.5, MEDIUM, Align::Center, DIM);
            }
            Some(Ok(list)) => {
                let max = (list.len() as f32 * 44.0 - area).max(0.0);
                let scroll = a.panel_scroll.min(max);
                g.clip(x - 2.0, y0, cw + 4.0, area);
                for (i, n) in list.iter().enumerate() {
                    let y = y0 + i as f32 * 44.0 - scroll;
                    if y + 40.0 < y0 || y > y0 + area {
                        continue;
                    }
                    let glyph = match n.bars {
                        0 | 1 => ic::WIFI_1,
                        2 => ic::WIFI_2,
                        3 => ic::WIFI_3,
                        _ => ic::WIFI,
                    };
                    let right = if n.connected { "Connected" } else if n.secure { "\u{1F512}" } else { "Open" };
                    let right = if right == "\u{1F512}" { "Secured" } else { right };
                    self.panel_row(x, y, cw, (y0, y0 + area), Act::WifiNet(i as u8), glyph, &n.ssid, "", right, n.connected);
                }
                g.unclip();
            }
        }
        if let Some(note) = &a.wifi_note {
            g.text(note, x, 290.0 - 30.0, cw, 18.0, 11.5, SEMIBOLD, Align::Center, DIM);
        }
    }

    fn panel_bt(&mut self, l: f32, w: f32) {
        let (x, cw) = (l + PAD, w - PAD * 2.0);
        self.panel_head(x, cw, "Bluetooth", Some((Act::BtScan, ic::REFRESH)));
        let a = self.a;
        let g = self.g;
        let y0 = TOP + 38.0;
        let area = 290.0 - y0 - 30.0;
        if a.bt.is_empty() && a.bt_note.is_none() {
            g.text(if a.bt_busy { "Loading paired devices…" } else { "No devices yet. Click ⟳ to scan." }, x, y0, cw, 40.0, 13.0, MEDIUM, Align::Center, FAINT);
        }
        let max = (a.bt.len() as f32 * 44.0 - area).max(0.0);
        let scroll = a.panel_scroll.min(max);
        g.clip(x - 2.0, y0, cw + 4.0, area);
        for (i, d) in a.bt.iter().enumerate() {
            let y = y0 + i as f32 * 44.0 - scroll;
            if y + 40.0 < y0 || y > y0 + area {
                continue;
            }
            let (sub, right) = match (d.paired, d.connected) {
                (true, true) => ("Paired", "Connected"),
                (true, false) => ("Paired", "Connect \u{203A}"),
                _ => ("Nearby", "Pair"),
            };
            self.panel_row(x, y, cw, (y0, y0 + area), Act::BtDev(i), ic::BLUETOOTH, &d.name, sub, right, d.connected);
        }
        g.unclip();
        if let Some(note) = &a.bt_note {
            let y = if a.bt.is_empty() { y0 + 11.0 } else { 290.0 - 30.0 };
            g.text(note, x, y, cw, 18.0, 11.5, SEMIBOLD, Align::Center, DIM);
        }
    }

    /// Hidden tray icons, like the taskbar's ^ flyout: click = the app's click, right-click = its menu.
    fn panel_tray(&mut self, l: f32, w: f32) {
        let (x, cw) = (l + PAD, w - PAD * 2.0);
        self.panel_head(x, cw, "Hidden icons", None);
        let a = self.a;
        let g = self.g;
        let y0 = TOP + 44.0;
        if a.tray.is_empty() {
            g.text("No hidden icons right now", x, y0, cw, 40.0, 13.0, MEDIUM, Align::Center, FAINT);
            return;
        }
        let per = 8usize;
        let cell = (cw - 7.0 * 12.0) / per as f32;
        for (i, (name, _, img)) in a.tray.iter().enumerate() {
            let (col, row) = ((i % per) as f32, (i / per) as f32);
            let ix = x + col * (cell + 12.0);
            let iy = y0 + row * (cell + 12.0);
            let act = Act::Tray(i as u8);
            let (hv, pr) = self.fb(act);
            let (cx, cy) = (ix + cell / 2.0, iy + cell / 2.0);
            scaled(g, 1.0 - 0.1 * pr, cx, cy, || {
                glass_tile(g, ix, iy, cell, cell, 18.0);
                if hv > 0.01 {
                    g.fill_rrect(ix, iy, cell, cell, 18.0, hex(0xFFFFFF, 0.08 * hv));
                }
                match img {
                    Some(im) => g.image(im, cx - 13.0, cy - 13.0, 26.0, 26.0, 4.0, 1.0),
                    None => {
                        let ini: String = name.chars().take(1).collect();
                        g.text(&ini, ix, iy, cell, cell, 16.0, BOLD, Align::Center, WHITE);
                    }
                }
            });
            if hv > 0.5 {
                let tw = g.measure(name, 11.5, MEDIUM).min(240.0) + 18.0;
                let tx = (cx - tw / 2.0).clamp(x, x + cw - tw);
                g.fill_rrect(tx, iy + cell + 4.0, tw, 24.0, 12.0, hex(0x2C2C2E, 0.97));
                g.text(name, tx, iy + cell + 4.0, tw, 24.0, 11.5, MEDIUM, Align::Center, WHITE);
            }
            self.hit([ix, iy, cell, cell], act);
        }
        g.text("Click: open · Right-click: app actions", x, 290.0 - 30.0, cw, 18.0, 11.0, MEDIUM, Align::Center, FAINT);
    }

}
