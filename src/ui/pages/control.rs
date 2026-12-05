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
    /// Four toggles, two level controls, and four shortcuts with a shared bottom edge.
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
        // ---- connectivity block (2x2) ----
        let bw = 176.0;
        glass_tile(g, x, top, bw, PANEL_BODY_H, 22.0);
        let toggles: [(u8, char, &str, Option<bool>, Option<u8>); 4] = [
            (0, ic::WIFI, "Wi-Fi", a.radios.wifi, Some(1)),
            (1, ic::BLUETOOTH, "Bluetooth", a.radios.bluetooth, Some(2)),
            (2, if a.mic_muted == Some(true) { ic::MIC_OFF } else { ic::MIC }, "Microphone", a.mic_muted.map(|m| !m), None),
            (3, ic::SUN, "Stay awake", Some(a.awake), None),
        ];
        for (i, (n, glyph, label, on, list)) in toggles.iter().enumerate() {
            let cx = x + bw / 4.0 + (i % 2) as f32 * bw / 2.0;
            let cy = top + 30.0 + (i / 2) as f32 * PANEL_BODY_H / 2.0;
            let act = Act::Quick(*n);
            let (hv, pr) = self.fb(act);
            let active = on.unwrap_or(false);
            let fill = if on.is_none() { hex(0xFFFFFF, 0.06) } else if active { BLUE } else { hex(0xFFFFFF, 0.14 + 0.06 * hv) };
            scaled(g, 1.0 - 0.1 * pr, cx, cy, || {
                g.circle(cx, cy, 20.0, fill);
                g.icon(*glyph, cx, cy, 17.0, if on.is_none() { FAINT } else { WHITE });
            });
            if on.is_some() {
                self.hit([cx - 22.0, cy - 22.0, 44.0, 44.0], act);
            }
            // The label opens the list (iOS: long-press; here a click on the name).
            let lact = list.map(Act::PanelView);
            let lh = lact.map_or(0.0, |la| a.hov(la));
            let text = if list.is_some() { format!("{label}  \u{203A}") } else { label.to_string() };
            g.text(&text, cx - bw / 4.0, cy + 22.0, bw / 2.0, 18.0, 11.0, SEMIBOLD, Align::Center, mix(if on.is_none() { FAINT } else { DIM }, WHITE, lh));
            if let Some(la) = lact {
                self.hit([cx - bw / 4.0, cy + 22.0, bw / 2.0, 20.0], la);
            }
        }
        // ---- sliders ----
        let sx = x + bw + gap;
        let sw = cw - bw - gap;
        let vol = a.volume_level();
        let speaker = if a.muted || vol <= 0.001 { ic::MUTE } else { ic::VOLUME };
        for (k, (glyph, v)) in [(ic::SUN, a.brightness), (speaker, vol)].into_iter().enumerate() {
            let sy = top + k as f32 * (PANEL_SLIDER_H + gap);
            let act = Act::QSlider(k as u8);
            let (hv, pr) = self.fb(act);
            let sh = PANEL_SLIDER_H + 2.0 * pr;
            let y0 = sy + (PANEL_SLIDER_H - sh) / 2.0;
            let filled = sw * v.clamp(0.0, 1.0);
            glass_tile(g, sx, y0, sw, sh, sh / 2.0);
            if filled > 0.0 {
                g.fill_rrect(sx, y0, filled, sh, filled.min(sh) / 2.0, hex(0xF5F5FA, 0.92 + 0.04 * hv));
            }
            let label = format!("{}%", (v * 100.0).round() as i32);
            let ink = hex(0x15151D, 0.86);
            g.icon(glyph, sx + 23.0, y0 + sh / 2.0, 17.0, if filled > 32.0 { ink } else { WHITE });
            g.text(&label, sx + sw - 56.0, y0, 40.0, sh, 12.5, SEMIBOLD, Align::Right, if filled > sw - 16.0 { ink } else { WHITE });
            self.hit([sx, sy, sw, PANEL_SLIDER_H], act);
        }
        // ---- tiles ----
        let ty = top + 2.0 * (PANEL_SLIDER_H + gap);
        let th = PANEL_ACTION_H;
        let tiles = [
            (Act::Quick(4), ic::DARK, "Dark mode", a.dark),
            (Act::PanelView(4), ic::SPEAKER, "Sound", false),
            (Act::Quick(5), ic::SCISSORS, "Snip", false),
            (Act::PanelView(3), ic::TRAY, "Hidden icons", false),
        ];
        let n = tiles.len() as f32;
        let tw = (sw - gap * (n - 1.0)) / n;
        for (i, (act, glyph, label, on)) in tiles.iter().enumerate() {
            let tx = sx + i as f32 * (tw + gap);
            let (hv, pr) = self.fb(*act);
            let cx = tx + tw / 2.0;
            scaled(g, 1.0 - 0.08 * pr, cx, ty + th / 2.0, || {
                if *on {
                    g.fill_rrect(tx, ty, tw, th, 15.0, hex(0xF5F5FA, 0.92));
                } else {
                    glass_tile(g, tx, ty, tw, th, 15.0);
                    if hv > 0.01 {
                        g.fill_rrect(tx, ty, tw, th, 15.0, hex(0xFFFFFF, 0.06 * hv));
                    }
                }
                let ic_c = if *on { hex(0x000000, 0.8) } else { WHITE };
                g.icon(*glyph, cx, ty + th / 2.0 - 9.0, 17.0, ic_c);
                g.text(label, tx, ty + th / 2.0 + 4.0, tw, 16.0, 11.0, SEMIBOLD, Align::Center, if *on { hex(0x000000, 0.75) } else { DIM });
            });
            self.hit([tx, ty, tw, th], *act);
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
        self.round_button(x + 16.0, top + 16.0, 16.0, Act::PanelView(0), |g| g.icon('\u{E76B}', x + 16.0, top + 16.0, 13.0, c));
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
            self.round_button(x + cw - 16.0, top + 16.0, 16.0, Act::ConnSettings, |g| g.icon('\u{E713}', x + cw - 16.0, top + 16.0, 13.0, c));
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
        self.panel_head(x, cw, "Wi-Fi", Some((Act::WifiScan, '\u{E72C}')));
        let a = self.a;
        let g = self.g;
        let y0 = TOP + 38.0;
        let area = 290.0 - y0 - 12.0;
        // Password for a secured network, right in the panel.
        if let Some(ssid) = &a.wifi_pw {
            let fy = y0;
            g.fill_rrect(x, fy, cw, 44.0, 14.0, hex(0xFFFFFF, 0.1));
            g.stroke_rrect(x, fy, cw, 44.0, 14.0, 1.3, with_alpha(BLUE, 0.9));
            g.icon('\u{E72E}', x + 22.0, fy + 22.0, 15.0, DIM);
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
                        0 | 1 => '\u{E872}',
                        2 => '\u{E873}',
                        3 => '\u{E874}',
                        _ => '\u{E701}',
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
        self.panel_head(x, cw, "Bluetooth", Some((Act::BtScan, '\u{E72C}')));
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
            self.panel_row(x, y, cw, (y0, y0 + area), Act::BtDev(i), '\u{E702}', &d.name, sub, right, d.connected);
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
