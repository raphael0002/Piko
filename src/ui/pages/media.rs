//! Media: now playing (any app with a Windows media session), switching between sessions, and
//! synced lyrics.

use super::super::*;

impl Ui<'_> {
    pub(in crate::ui) fn media(&mut self, l: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let Some(m) = &a.media else {
            return self.empty(l, TOP - 6.0, w, h - TOP, ic::MUSIC, "Nothing playing", "Play something in Spotify, YouTube or any player", None);
        };
        let mw = if a.lyrics_on { 470.0 } else { w };
        let (ax, ay, s) = (l + PAD, TOP, 108.0);
        match &a.art {
            Some(img) => g.image(img, ax, ay, s, s, 18.0, 1.0),
            None => {
                g.fill_rrect(ax, ay, s, s, 18.0, hex(0xFFFFFF, 0.1));
                g.icon(ic::MUSIC, ax + s / 2.0, ay + s / 2.0, 30.0, DIM);
            }
        }
        let tx = ax + s + 20.0;
        let tw = l + mw - PAD - tx;
        // Lyrics toggle.
        let (lx, ly) = (l + mw - PAD - 17.0, TOP + 15.0);
        self.icon_button(lx, ly, ic::LYRICS, Act::Lyrics, a.lyrics_on, if a.lyrics_on { "Hide lyrics" } else { "Lyrics" });
        // Several players: a chip with the source switches to the next one.
        let mut title_w = tw - 44.0;
        if m.sessions.len() > 1 {
            let cur = m.sessions.iter().position(|s| s.0 == m.source).unwrap_or(0);
            let next = (cur + 1) % m.sessions.len();
            let label = format!("{}  \u{21C4}", m.sessions.get(cur).map_or(m.app.as_str(), |s| s.1.as_str()));
            let cw = g.measure(&label, 11.5, SEMIBOLD) + 18.0;
            let cx = lx - 22.0 - cw;
            let act = Act::Session(next as u8);
            let hv = a.hov(act);
            g.fill_rrect(cx, ly - 12.0, cw, 24.0, 12.0, hex(0xFFFFFF, 0.08 + 0.08 * hv));
            g.text(&label, cx, ly - 12.0, cw, 24.0, 11.5, SEMIBOLD, Align::Center, mix(DIM, WHITE, hv));
            self.hit([cx, ly - 12.0, cw, 24.0], act);
            if hv > 0.6 {
                self.tip = Some((format!("Switch to {}", m.sessions[next].1), cx + cw / 2.0, ly - 12.0, ly + 12.0));
            }
            title_w = cx - tx - 8.0;
        }
        g.text(&m.title, tx, TOP + 2.0, title_w, 26.0, 18.0, SEMIBOLD, Align::Left, WHITE);
        let sub = match (m.artist.is_empty(), m.app.is_empty()) {
            (false, false) => format!("{} · {}", m.artist, m.app),
            (false, true) => m.artist.clone(),
            (true, _) => m.app.clone(),
        };
        g.text(&sub, tx, TOP + 28.0, tw - 44.0, 20.0, 14.0, MEDIUM, Align::Left, DIM);

        // scrubber
        let py = TOP + 64.0;
        let mut pos = m.position();
        if let Some(sx) = a.scrub {
            pos = (((sx - tx) / tw).clamp(0.0, 1.0) * m.dur_ms as f32) as i64;
        }
        let f = if m.dur_ms > 0 { pos as f32 / m.dur_ms as f32 } else { 0.0 };
        let hv = if a.scrub.is_some() { 1.0 } else { a.hov(Act::Seek) };
        let accent = if a.art.is_some() { mix(a.accent, WHITE, 0.10) } else { hex(0xEA41C9, 1.0) };
        let time = if a.anim_ok && !a.saver { clock() } else { 0.0 };
        media_progress(g, tx, py, tw, f, hv, (time, a.play_morph.value.clamp(0.0, 1.0)), accent, m.can_seek || f > 0.0, [1.0; 3]);
        if m.can_seek {
            self.hit([tx - 8.0, py - 12.0, tw + 16.0, 24.0], Act::Seek);
        }
        if m.dur_ms > 0 {
            g.text(&mmss(pos), tx, py + 8.0, 80.0, 18.0, 12.0, MEDIUM, Align::Left, DIM);
            g.text(&mmss(m.dur_ms), tx + tw - 80.0, py + 8.0, 80.0, 18.0, 12.0, MEDIUM, Align::Right, DIM);
        } else {
            g.text("Live", tx, py + 8.0, 80.0, 18.0, 12.0, MEDIUM, Align::Left, DIM);
        }
        // transport
        let (cx, cy) = (tx + tw / 2.0, TOP + 112.0);
        self.round_button(cx - 64.0, cy, 20.0, Act::Prev, |g| skip_glyph(g, cx - 64.0, cy, 22.0, -1.0, WHITE));
        let pm = a.play_morph.value.clamp(0.0, 1.0);
        self.round_button(cx, cy, 25.0, Act::Toggle, |g| {
            // symbol replace: play and pause cross-scale through each other
            if pm < 0.999 {
                faded(g, 1.0 - pm, || scaled(g, 1.0 - 0.45 * pm, cx, cy, || play_glyph(g, cx, cy, 24.0, WHITE)));
            }
            if pm > 0.001 {
                faded(g, pm, || scaled(g, 0.55 + 0.45 * pm, cx, cy, || pause_glyph(g, cx, cy, 22.0, WHITE)));
            }
        });
        self.round_button(cx + 64.0, cy, 20.0, Act::Next, |g| skip_glyph(g, cx + 64.0, cy, 22.0, 1.0, WHITE));
        if a.lyrics_on {
            self.lyrics(l + mw, w - mw, h);
        }
    }

    /// Apple-Music-style: the sung line is crisp; others dim and blur with distance.
    fn lyrics(&mut self, px: f32, pw: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let (x, w, top, bot) = (px, pw - PAD, TOP - 4.0, h - 14.0);
        let cy = top + (bot - top) * 0.42;
        let msg = |t: &str| g.text(t, x, top, w, bot - top, 14.0, MEDIUM, Align::Center, DIM);
        if !a.store.settings.lyrics {
            return msg("Lyrics are off (Settings → Music)");
        }
        let (Some(l), Some(m)) = (&a.lyrics, &a.media) else { return msg("Looking for lyrics…") };
        if l.lines.is_empty() {
            return msg("No synced lyrics for this song");
        }
        let active = l.active(m.position() + 250);
        for (i, (t, line)) in l.lines.iter().enumerate() {
            let y = cy + i as f32 * LYRIC_LINE - a.lscroll.value - LYRIC_LINE / 2.0;
            if y < top - LYRIC_LINE || y > bot {
                continue;
            }
            let edge = ((y - top) / LYRIC_LINE).min((bot - y - LYRIC_LINE) / LYRIC_LINE).clamp(-1.0, 0.0) + 1.0;
            let d = ((y + LYRIC_LINE / 2.0 - cy) / LYRIC_LINE).abs();
            let is_act = active == Some(i);
            let act = Act::Line(*t);
            let hv = self.a.hov(act);
            let alpha = if is_act { 1.0 } else { (0.42 - d * 0.06).max(0.14) + 0.4 * hv } * edge;
            let text = if line.is_empty() { "♪" } else { line.as_str() };
            let blur = if is_act || !a.anim_ok { 0.0 } else { (d * 1.1).min(3.5) * (1.0 - hv) };
            let s = if is_act { 1.0 } else { 0.94 };
            faded(g, alpha, || {
                scaled(g, s, x, y + LYRIC_LINE / 2.0, || {
                    g.blurred(blur, || g.text(text, x, y, w / s, LYRIC_LINE, 19.0, BOLD, Align::Left, WHITE));
                });
            });
            if y > top && y + LYRIC_LINE < bot {
                self.hit([x - 6.0, y, w + 6.0, LYRIC_LINE], act);
            }
        }
    }
}
