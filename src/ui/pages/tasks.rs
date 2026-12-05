//! Tasks (natural due times, reminders) and Notes (quick local notes, autosaved).

use super::super::*;

const DOW: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

impl Ui<'_> {
    pub(in crate::ui) fn todo(&mut self, l: f32, w: f32) {
        let (a, g) = (self.a, self.g);
        let now = now_ms();
        let (fx, fy, fw, fh) = (l + PAD, TOP - 6.0, w - PAD * 2.0, 38.0);
        self.field([fx, fy, fw, fh], Field::Todo, "Add a task — try “Call Sam @ 18:30” or “tea in 20m”", ic::ADD, Act::TodoInput, ORANGE, false);

        let todos = &a.store.todos;
        if todos.is_empty() {
            return self.empty(l, TOP + 40.0, w, 150.0, ic::TASKS, "Nothing to do", "Add a task above; with a time, the notch reminds you", None);
        }
        let mut order: Vec<usize> = (0..todos.len()).collect();
        order.sort_by_key(|&i| (todos[i].done, todos[i].due.unwrap_or(i64::MAX), i));
        let open = todos.iter().filter(|t| !t.done).count();
        let total = order.len();
        let start = a.todo_scroll.min(total.saturating_sub(TODO_ROWS));
        for (row, slot) in (start..total).take(TODO_ROWS).enumerate() {
            let ry = TOP + 40.0 + row as f32 * 34.0;
            let i = order[slot];
            let t = &todos[i];
            let row_hot = a.mouse.1 >= ry && a.mouse.1 < ry + 34.0 && a.mouse.0 >= l && a.mouse.0 < l + w;
            if row_hot {
                g.fill_rrect(l + PAD - 8.0, ry + 1.0, w - PAD * 2.0 + 16.0, 32.0, 10.0, hex(0xFFFFFF, 0.05));
            }
            let (ccx, ccy) = (l + PAD + 12.0, ry + 17.0);
            let check = Act::TodoCheck(i);
            let (chv, cpr) = self.fb(check);
            scaled(g, 1.0 - 0.2 * cpr, ccx, ccy, || {
                if t.done {
                    g.circle(ccx, ccy, 9.0, GREEN);
                    g.icon(ic::CHECK, ccx, ccy + 0.5, 9.0, BLACK);
                } else {
                    g.stroke_circle(ccx, ccy, 8.5, 1.7, mix(DIM, WHITE, chv));
                }
            });
            self.hit([l + PAD - 6.0, ry, 36.0, 34.0], check);
            let due_txt = t.due.map(|d| {
                let dl = local_at(d);
                if local_at(now).key() == dl.key() { dl.hhmm() } else { format!("{} {}", DOW[dl.dow as usize % 7], dl.hhmm()) }
            });
            let right = if row_hot { 44.0 } else { PAD };
            let due_w = if due_txt.is_some() { 76.0 } else { 0.0 };
            let txw = w - PAD - 36.0 - right - due_w - 8.0;
            let tx = l + PAD + 32.0;
            g.text(&t.text, tx, ry, txw, 34.0, 14.0, REGULAR, Align::Left, if t.done { FAINT } else { WHITE });
            if t.done {
                let sw = g.measure(&t.text, 14.0, REGULAR).min(txw);
                g.line(tx, ry + 17.5, tx + sw, ry + 17.5, 1.3, FAINT);
            }
            if let Some(d) = due_txt {
                let overdue = !t.done && t.due.is_some_and(|x| x < now);
                g.text(&d, l + w - right - due_w, ry, due_w, 34.0, 12.5, MEDIUM, Align::Right, if overdue { RED } else { DIM });
            }
            if row_hot {
                let del = Act::TodoDelete(i);
                let dx = l + w - PAD - 12.0;
                let c = mix(DIM, WHITE, a.hov(del));
                self.round_button(dx, ry + 17.0, 13.0, del, |g| g.icon(ic::CLOSE, dx, ry + 17.0, 10.0, c));
            }
        }
        let footer = if total > TODO_ROWS { format!("{open} open · scroll for more") } else { format!("{open} open") };
        g.text(&footer, l + PAD, TOP + 40.0 + TODO_ROWS as f32 * 34.0 + 2.0, w - PAD * 2.0, 16.0, 11.0, MEDIUM, Align::Right, FAINT);
    }

    pub(in crate::ui) fn notes(&mut self, l: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let x = l + PAD;
        let notes = &a.store.notes;
        // ---- list ----
        let lw = 188.0;
        self.title(x, "Notes", "");
        self.buttons_right(x + lw, TOP - 8.0, &[("New", Some(ic::ADD), Act::NoteNew, Style::Plain)]);
        let (y0, vh, stride) = (TOP + 26.0, h - TOP - 38.0, 46.0);
        if notes.is_empty() {
            g.text("No notes yet", x, y0 + 8.0, lw, 20.0, 13.0, MEDIUM, Align::Left, FAINT);
        }
        let off = self.scroll(Page::Notes, vh, notes.len() as f32 * stride - 4.0);
        self.push_clip([x - 4.0, y0, lw + 8.0, vh]);
        for (i, n) in notes.iter().enumerate() {
            let y = y0 + i as f32 * stride - off;
            if y + 42.0 < y0 || y > y0 + vh {
                continue;
            }
            let on = i == a.note_sel;
            self.row_bg([x, y, lw, 42.0], Some(Act::NoteSel(i)), on);
            g.text(n.title(), x + 12.0, y + 3.0, lw - 20.0, 20.0, 13.0, SEMIBOLD, Align::Left, WHITE);
            let second = n.text.lines().map(str::trim).filter(|l| !l.is_empty()).nth(1).unwrap_or("");
            let sub = if second.is_empty() { ago(n.updated, now_ms()) } else { format!("{} · {second}", ago(n.updated, now_ms())) };
            g.text(&sub, x + 12.0, y + 21.0, lw - 20.0, 17.0, 11.0, MEDIUM, Align::Left, DIM);
        }
        self.pop_clip();
        // ---- editor ----
        let ex = x + lw + 14.0;
        let ew = l + w - PAD - ex;
        let (ey, eh) = (TOP - 8.0, h - TOP - 4.0);
        let editing = a.field == Field::Note && a.edit.focused;
        let hv = a.hov(Act::NoteEdit);
        g.fill_rrect(ex, ey, ew, eh, 16.0, hex(0xFFFFFF, if editing { 0.09 } else { 0.05 + 0.03 * hv }));
        if editing {
            g.stroke_rrect(ex, ey, ew, eh, 16.0, 1.2, with_alpha(ORANGE, 0.7));
        }
        self.hit([ex, ey, ew, eh - 34.0], Act::NoteEdit);
        let text = if a.field == Field::Note { a.edit.string() } else { notes.get(a.note_sel).map(|n| n.text.clone()).unwrap_or_default() };
        let (tx, ty, tw) = (ex + 16.0, ey + 14.0, ew - 32.0);
        let th = eh - 14.0 - 42.0;
        if text.is_empty() {
            g.text(if notes.is_empty() { "Click to write a note. It saves as you type." } else { "Empty note" }, tx, ty, tw, 20.0, 13.5, REGULAR, Align::Left, FAINT);
        }
        // Keep the caret in view: scroll the text up when it runs past the bottom.
        let cursor16 = if editing { a.edit.text[..a.edit.cursor].iter().map(|c| c.len_utf16()).sum() } else { 0 };
        let (cx, cy, ch) = if editing { g.caret_pos(&text, tw, 13.5, cursor16) } else { (0.0, 0.0, 18.0) };
        let shift = (cy + ch - th).max(0.0);
        g.clip(tx - 2.0, ty, tw + 4.0, th);
        if let (true, Some((s0, s1))) = (editing, a.edit.selection()) {
            // Selection, line by line.
            let to16 = |i: usize| a.edit.text[..i].iter().map(|c| c.len_utf16()).sum::<usize>();
            let (x0, y0s, lh) = g.caret_pos(&text, tw, 13.5, to16(s0));
            let (x1, y1s, _) = g.caret_pos(&text, tw, 13.5, to16(s1));
            let mut ly = y0s;
            while ly <= y1s + 0.5 {
                let (sx, ex2) = (if (ly - y0s).abs() < 0.5 { x0 } else { 0.0 }, if (ly - y1s).abs() < 0.5 { x1 } else { tw });
                g.fill_rect(tx + sx, ty + ly - shift, (ex2 - sx).max(2.0), lh, hex(0x0A84FF, 0.4));
                ly += lh;
            }
        }
        g.text_wrapped(&text, tx, ty - shift, tw, 13.5, REGULAR, WHITE, true);
        if editing {
            g.fill_rect(tx + cx, ty + cy - shift + 1.0, 1.6, ch - 2.0, ORANGE);
        }
        g.unclip();
        // Footer: what's saved, copy, delete.
        let fy = ey + eh - 34.0;
        let words = text.split_whitespace().count();
        g.text(&format!("{words} words · saved on this PC"), tx, fy, tw, 28.0, 11.0, MEDIUM, Align::Left, FAINT);
        if !notes.is_empty() {
            self.mini(ex + ew - 22.0, fy + 14.0, ic::DELETE, Act::NoteDelete, DIM, "Delete note");
            self.mini(ex + ew - 54.0, fy + 14.0, ic::COPY, Act::NoteCopy, DIM, "Copy");
        }
    }
}
