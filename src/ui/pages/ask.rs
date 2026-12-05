//! AI: the Ask bar (Ctrl+Alt+Space) and one-click actions on what you copied. Nothing is
//! sent anywhere until you ask, and the chip row says which AI receives it.

use super::super::*;

impl Ui<'_> {
    /// Actions on the latest copied text: what each does, and who gets the text.
    fn ai_actions(&mut self, x: f32, y: f32, w: f32) {
        let (a, g) = (self.a, self.g);
        let keys = a.providers_with_keys();
        let latest = a.clips.first();
        g.text("On what you copied", x + 4.0, y, w, 18.0, 11.5, SEMIBOLD, Align::Left, DIM);
        let mut cx = x + 2.0;
        for (n, label, icon) in [(1u8, "Summarize", ic::NOTE), (2, "Rewrite", ic::REFRESH), (3, "Explain", ic::INFO), (4, "Translate", ic::KEYBOARD)] {
            cx += self.button(cx, y + 22.0, label, Some(icon), Act::AiAction(n), Style::Plain) + 6.0;
        }
        let note = match (latest, keys.first()) {
            (None, _) => "Copy some text first".to_string(),
            (Some(t), Some(first)) => {
                // The AI it goes to: the chosen one if it has a key, else the first that does.
                let to = keys.iter().find(|k| k.index() == a.ask.provider).unwrap_or(first);
                format!("Sends “{}” to {} only when you click", one_line(t, 40), to.name())
            }
            (Some(_), None) => "Add a key in Settings → Ask to use these".to_string(),
        };
        g.text(&note, x + 4.0, y + 54.0, w - 8.0, 18.0, 11.0, MEDIUM, Align::Left, FAINT);
    }

    /// Ask bar: one field, the answer typing itself out below. Tab switches to Translate.
    pub(in crate::ui) fn ask(&mut self, l: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let k = &a.ask;
        let (fx, fy, fw, fh) = (l + PAD, TOP - 8.0, w - PAD * 2.0, 44.0);
        let focused = a.edit.focused && a.field == Field::Ask;
        let accent = if k.translate { CYAN } else { PURPLE };
        g.fill_rrect(fx, fy, fw, fh, 14.0, hex(0xFFFFFF, if focused { 0.12 } else { 0.08 }));
        if focused {
            g.stroke_rrect(fx, fy, fw, fh, 14.0, 1.3, with_alpha(accent, 0.85));
        }
        // The field's hit goes first so the chips drawn on top of it win their clicks.
        self.hit([fx, fy, fw, fh], Act::AskInput);
        g.icon(ic::SPARKLE, fx + 22.0, fy + fh / 2.0, 15.0, accent);
        // mode chip
        let chip = if k.translate { "Translate  ⇥" } else { "Ask  ⇥" };
        let cw = g.measure(chip, 11.5, SEMIBOLD) + 20.0;
        g.fill_rrect(fx + fw - cw - 9.0, fy + 9.0, cw, 26.0, 13.0, with_alpha(accent, 0.18));
        g.text(chip, fx + fw - cw - 9.0, fy + 9.0, cw, 26.0, 11.5, SEMIBOLD, Align::Center, accent);
        // Which AI answers: a chip you click to switch (only AIs with a key are offered).
        let have = a.providers_with_keys();
        let mut chips_w = cw;
        if !have.is_empty() {
            let p = crate::ask::Provider::from_index(k.provider);
            let label = if have.len() > 1 { format!("{}  ⇄", p.name()) } else { p.name().to_string() };
            let pw = g.measure(&label, 11.5, SEMIBOLD) + 20.0;
            let px = fx + fw - cw - 9.0 - pw - 6.0;
            let (hv, pr) = self.fb(Act::AskProvider);
            scaled(g, 1.0 - 0.06 * pr, px + pw / 2.0, fy + 22.0, || {
                g.fill_rrect(px, fy + 9.0, pw, 26.0, 13.0, hex(0xFFFFFF, 0.08 + 0.08 * hv));
                g.text(&label, px, fy + 9.0, pw, 26.0, 11.5, SEMIBOLD, Align::Center, WHITE);
            });
            if have.len() > 1 {
                self.hit([px, fy + 9.0, pw, 26.0], Act::AskProvider);
            }
            chips_w += pw + 6.0;
        }
        let tx = fx + 42.0;
        let avail = fw - 42.0 - chips_w - 18.0;
        if a.edit.text.is_empty() {
            let hint = if k.translate { "Type or paste text to translate" } else { "Ask anything — or 12*4=, 100usd to idr=" };
            g.text(hint, tx, fy, avail, fh, 14.5, REGULAR, Align::Left, FAINT);
            if focused {
                g.fill_rect(tx, fy + 11.0, 1.8, fh - 22.0, accent);
            }
        } else {
            let text: String = a.edit.text.iter().collect();
            let before: String = a.edit.text[..a.edit.cursor].iter().collect();
            let caret = g.measure(&before, 14.5, REGULAR);
            let shift = (caret - avail + 8.0).max(0.0);
            g.clip(tx, fy, avail, fh);
            if let (true, Some((s0, s1))) = (focused, a.edit.selection()) {
                let x0 = g.measure(&a.edit.text[..s0].iter().collect::<String>(), 14.5, REGULAR);
                let x1 = g.measure(&a.edit.text[..s1].iter().collect::<String>(), 14.5, REGULAR);
                g.fill_rrect(tx - shift + x0, fy + 9.0, (x1 - x0).max(2.0), fh - 18.0, 4.0, hex(0x0A84FF, 0.45));
            }
            g.text(&text, tx - shift, fy, avail + shift + 400.0, fh, 14.5, REGULAR, Align::Left, WHITE);
            if focused {
                g.fill_rect(tx - shift + caret, fy + 11.0, 1.8, fh - 22.0, accent);
            }
            // live answer for sums, like Spotlight
            if !k.translate && !text.ends_with('=') && crate::calc::looks_like_math(&text) {
                if let Ok(v) = crate::calc::eval(&text) {
                    let tw = g.measure(&text, 14.5, REGULAR);
                    g.text(&format!("= {}", crate::calc::fmt(v)), tx - shift + tw + 12.0, fy, 240.0, fh, 14.5, MEDIUM, Align::Left, DIM);
                }
            }
            g.unclip();
        }

        let ay = fy + fh + 14.0;
        if k.busy && k.answer.is_empty() {
            let t = clock();
            for i in 0..3 {
                let p = ((t * 3.0 - i as f32 * 0.35).sin() * 0.5 + 0.5).powf(2.0);
                g.circle(tx + 4.0 + i as f32 * 14.0, ay + 10.0 - 3.0 * p, 3.6, with_alpha(accent, 0.35 + 0.65 * p));
            }
            return;
        }
        if k.answer.is_empty() {
            return self.ai_actions(fx, ay, fw);
        }
        if !k.query.is_empty() && k.action > 0 {
            g.text(&k.query, fx + 4.0, ay - 6.0, fw - 8.0, 18.0, 11.5, MEDIUM, Align::Left, FAINT);
        }
        let bottom = h - 8.0;
        if k.math {
            g.text(&k.answer, fx + 6.0, ay, fw - 12.0, 44.0, 30.0, BOLD, Align::Left, WHITE);
        } else {
            let shown: String = k.answer.chars().take(k.shown as usize).collect();
            let color = if k.err { ORANGE } else { WHITE };
            g.clip(fx, ay - 2.0, fw, (bottom - 30.0 - ay).max(0.0) + 2.0);
            if k.translate && !k.err {
                let cw = (fw - 24.0) / 2.0;
                g.text_wrapped(&k.query, fx + 4.0, ay - k.scroll, cw, 14.0, REGULAR, DIM, true);
                g.fill_rect(fx + cw + 11.0, ay, 1.0, (bottom - 34.0 - ay).max(0.0), hex(0xFFFFFF, 0.12));
                g.text_wrapped(&shown, fx + cw + 24.0, ay - k.scroll, cw, 14.0, REGULAR, color, true);
            } else {
                g.text_wrapped(&shown, fx + 4.0, ay - k.scroll, fw - 8.0, 14.0, REGULAR, color, true);
            }
            g.unclip();
        }
        if !k.busy && !k.err {
            let copied = now_ms() - k.copied_at < 1200;
            self.text_button([fx + fw - 70.0, bottom - 26.0, 70.0, 22.0], if copied { "Copied ✓" } else { "Copy" }, Act::AskCopy);
        }
    }

}
