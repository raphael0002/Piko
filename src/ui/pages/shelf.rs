//! Shelf (files kept close: every one reachable in a strip that scrolls sideways, like a real
//! shelf) and Clipboard (searchable history with pins).

use super::super::*;

impl Ui<'_> {
    pub(in crate::ui) fn shelf(&mut self, l: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let x = l + PAD;
        let cw = w - PAD * 2.0;
        let shelf = &a.store.shelf;
        let n = shelf.len();
        self.title(x, "Shelf", &match n {
            0 => String::new(),
            1 => "1 file".into(),
            n => format!("{n} files"),
        });
        // Header actions: phone QR sharing (live dot while serving), clear (confirm).
        let sharing = a.share_url.is_some();
        let mut items: Vec<(&str, Option<char>, Act, Style)> = vec![(if a.show_qr { "Done" } else { "Phone" }, Some(ic::PHONE), Act::Phone, Style::Plain)];
        if n > 0 && !a.show_qr {
            items.push(("Clear", None, Act::ShelfClear, Style::Danger));
        }
        let bx = self.buttons_right(l + w - PAD, TOP - 8.0, &items);
        if sharing {
            g.circle(bx + 10.0, TOP - 4.0, 3.0, BLUE);
        }
        let (ay, ah) = (TOP + 26.0, h - TOP - 40.0);
        if a.show_qr {
            return self.phone_card(x - 4.0, ay, cw + 8.0, ah);
        }
        if a.dragging_files {
            return self.drop_zones(x - 4.0, ay, cw + 8.0, ah);
        }
        if n == 0 {
            g.stroke_rrect(x - 4.0, ay, cw + 8.0, ah, 18.0, 1.2, hex(0xFFFFFF, 0.16));
            return self.empty(x, ay, cw, ah, ic::FOLDER, "Drop files here to keep them close", "They stay where they are: the shelf keeps a link. Drag them out to use them.", None);
        }
        // Tiles: one row while they fit, then two rows; columns fill top-to-bottom, so the
        // newest files are always at the start and the strip scrolls sideways.
        let rows = if n > SHELF_ONE_ROW { 2 } else { 1 };
        let cols = n.div_ceil(rows);
        let tile_h = if rows == 1 { ah } else { (ah - 8.0) / 2.0 };
        let view = [x - 4.0, ay, cw + 8.0, ah];
        let content = cols as f32 * TILE_STRIDE - 8.0;
        let max = (content - view[2]).max(0.0);
        a.scroll_max.borrow_mut().insert(Page::Shelf, max);
        let off = a.shelf_x.value.clamp(-40.0, max + 40.0);
        self.push_clip(view);
        for (i, p) in shelf.iter().enumerate() {
            let (col, row) = ((i / rows) as f32, (i % rows) as f32);
            let tx = view[0] + col * TILE_STRIDE - off;
            let ty = ay + row * (tile_h + 8.0);
            if tx + 76.0 < view[0] || tx > view[0] + view[2] {
                continue;
            }
            // Tiles fade at the edges while there's more to scroll to.
            let edge = if max > 0.0 { ((tx + 76.0 - view[0]) / 28.0).min((view[0] + view[2] - tx) / 28.0).clamp(0.25, 1.0) } else { 1.0 };
            faded(g, edge, || self.shelf_tile(i, p, tx, ty, tile_h));
        }
        self.pop_clip();
        if max > 0.0 {
            // Scroll track under the strip: where you are, how much there is.
            let ty = ay + ah + 8.0;
            g.fill_rrect(view[0] + 2.0, ty, view[2] - 4.0, 3.0, 1.5, hex(0xFFFFFF, 0.08));
            let tw = ((view[2] - 4.0) * view[2] / content).max(30.0);
            let tx = view[0] + 2.0 + (view[2] - 4.0 - tw) * (off / max).clamp(0.0, 1.0);
            g.fill_rrect(tx, ty, tw, 3.0, 1.5, hex(0xFFFFFF, 0.32));
        }
    }

    fn shelf_tile(&mut self, i: usize, p: &str, tx: f32, ty: f32, th: f32) {
        let (a, g) = (self.a, self.g);
        let act = Act::ShelfItem(i);
        let (hv, pr) = self.fb(act);
        let hv = hv.max(a.hov(Act::ShelfRemove(i)));
        let small = th < 100.0;
        let side = if small { 40.0 } else { 52.0 };
        let missing = !std::path::Path::new(p).exists();
        scaled(g, 1.0 - 0.06 * pr, tx + 38.0, ty + th / 2.0, || {
            g.fill_rrect(tx, ty, 76.0, th, 14.0, hex(0xFFFFFF, 0.04 + 0.08 * hv));
            let iy = ty + (th - side - 22.0) / 2.0;
            match a.thumbs.get(&path_key(p)) {
                Some(img) if !missing => g.image(img, tx + (76.0 - side) / 2.0, iy, side, side, 10.0, 1.0),
                _ => g.icon(if missing { ic::WARNING } else { ic::DOC }, tx + 38.0, iy + side / 2.0, side * 0.45, if missing { YELLOW } else { DIM }),
            }
            g.text(file_name(p), tx + 4.0, iy + side + 4.0, 68.0, 18.0, 11.0, MEDIUM, Align::Center, if missing { FAINT } else { WHITE });
        });
        self.hit([tx, ty, 76.0, th], act);
        if hv > 0.6 {
            self.tip = Some((if missing { format!("Moved or deleted · {}", file_name(p)) } else { file_name(p).to_string() }, tx + 38.0, ty, ty + th));
        }
        if hv > 0.01 {
            let (rx, ry) = (tx + 66.0, ty + 10.0);
            faded(g, hv, || {
                g.circle(rx, ry, 9.0, hex(0x3A3A3C, 1.0));
                g.icon(ic::CLOSE, rx, ry, 7.5, WHITE);
            });
            self.hit([rx - 10.0, ry - 10.0, 20.0, 20.0], Act::ShelfRemove(i));
        }
    }

    /// While files are dragged over: keep them, or (Quick Share on) send them to a phone.
    fn drop_zones(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let send_w = if a.qs_on { w * 0.4 } else { 0.0 };
        let keep_w = w - send_w - if a.qs_on { 10.0 } else { 0.0 };
        let hot_keep = !a.drop_send;
        g.fill_rrect(x, y, keep_w, h, 18.0, with_alpha(BLUE, if hot_keep { 0.16 } else { 0.05 }));
        g.stroke_rrect(x, y, keep_w, h, 18.0, 1.6, if hot_keep { BLUE } else { hex(0xFFFFFF, 0.2) });
        g.icon(ic::FOLDER, x + keep_w / 2.0, y + h / 2.0 - 14.0, 20.0, if hot_keep { WHITE } else { DIM });
        g.text("Keep on the shelf", x, y + h / 2.0 + 4.0, keep_w, 20.0, 13.0, MEDIUM, Align::Center, if hot_keep { WHITE } else { DIM });
        if a.qs_on {
            let sx = x + keep_w + 10.0;
            let hot = a.drop_send;
            g.fill_rrect(sx, y, send_w, h, 18.0, with_alpha(BLUE, if hot { 0.16 } else { 0.05 }));
            g.stroke_rrect(sx, y, send_w, h, 18.0, 1.6, if hot { BLUE } else { hex(0xFFFFFF, 0.2) });
            g.icon(ic::PHONE, sx + send_w / 2.0, y + h / 2.0 - 14.0, 20.0, if hot { WHITE } else { DIM });
            g.text("Send with Quick Share", sx, y + h / 2.0 + 4.0, send_w, 20.0, 13.0, MEDIUM, Align::Center, if hot { WHITE } else { DIM });
            self.hit([sx, y, send_w, h], Act::DropSend);
        }
    }

    /// Pairing card: QR on white (pixel-snapped so phones read it instantly), then how-to and stop.
    fn phone_card(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        g.fill_rrect(x, y, w, h, 18.0, hex(0xFFFFFF, 0.06));
        let Some(url) = &a.share_url else {
            g.text("Couldn't start sharing", x + 18.0, y + 20.0, w - 36.0, 20.0, 14.0, SEMIBOLD, Align::Left, WHITE);
            g.text("Another app may be using ports 47800–47809, or there's no network.", x + 18.0, y + 42.0, w - 36.0, 40.0, 12.5, MEDIUM, Align::Left, DIM);
            return;
        };
        if let Some(qr) = &a.share_qr {
            let pad = 14.0;
            let (qx, full) = draw_qr(g, a.scale, qr, x + pad, y + h / 2.0, h - pad * 2.0);
            let tx = qx + full + 24.0;
            let tw = x + w - tx - pad - 6.0;
            let mut ty = y + pad + 2.0;
            // Live badge, then what it is.
            g.fill_rrect(tx, ty, 62.0, 22.0, 11.0, with_alpha(GREEN, 0.16));
            g.circle(tx + 12.0, ty + 11.0, 3.5, GREEN);
            g.text("Live", tx + 21.0, ty, 40.0, 22.0, 11.5, SEMIBOLD, Align::Left, GREEN);
            ty += 32.0;
            g.text("Open Perch on your phone", tx, ty, tw, 26.0, 19.0, SEMIBOLD, Align::Left, WHITE);
            ty += 30.0;
            ty += g.text_wrapped("Scan it with the camera: it opens in the browser, no app.", tx, ty, tw, 12.5, MEDIUM, DIM, true) + 12.0;
            // What the phone gets, one line each.
            for (icon, line) in [(ic::CLIPBOARD, "Clipboard and shelf, live both ways"), (ic::HOME, "Add to Home Screen to open it like an app"), (ic::WIFI, "Works on this Wi-Fi only, nothing leaves it")] {
                if ty + 20.0 > y + h - pad - 40.0 {
                    break; // a short card keeps room for the buttons
                }
                g.fill_rrect(tx, ty, 20.0, 20.0, 6.0, hex(0xFFFFFF, 0.08));
                g.icon(icon, tx + 10.0, ty + 10.0, 10.5, hex(0xFFFFFF, 0.8));
                g.text(line, tx + 30.0, ty, tw - 30.0, 20.0, 12.0, MEDIUM, Align::Left, hex(0xFFFFFF, 0.72));
                ty += 24.0;
            }
            // Bottom row: Stop on the left, the address beside it.
            let by = y + h - pad - 28.0;
            let bw = self.button(tx, by, "Stop sharing", None, Act::PhoneStop, Style::Danger);
            let host = url.trim_start_matches("http://").split('/').next().unwrap_or("");
            g.icon(ic::LINK, tx + bw + 20.0, by + 13.0, 11.0, FAINT);
            g.text(host, tx + bw + 32.0, by, tw - bw - 32.0, 26.0, 12.0, MEDIUM, Align::Left, FAINT);
        }
    }

    pub(in crate::ui) fn clipboard(&mut self, l: f32, w: f32, h: f32) {
        let (a, g) = (self.a, self.g);
        let x = l + PAD;
        let cw = w - PAD * 2.0;
        let view = a.clip_view();
        let total = a.clips.len() + a.clip_pins.iter().filter(|p| !a.clips.contains(p)).count();
        self.title(x, "Clipboard", &if total == 0 { String::new() } else { format!("{total} items") });
        if !a.store.settings.clipboard_history {
            return self.empty(l, TOP + 10.0, w, h - TOP - 20.0, ic::CLIPBOARD, "Clipboard history is off", "Kept in memory only, never on disk. Password managers are skipped.", Some(("Turn on in Settings", Act::SettingsAt(crate::settings::SEC_CLIPBOARD))));
        }
        let seg = [("All", Act::ClipFilter(0)), ("Pinned", Act::ClipFilter(1)), ("Links", Act::ClipFilter(2))];
        let sw = g.measure("All", 12.0, SEMIBOLD) + g.measure("Pinned", 12.0, SEMIBOLD) + g.measure("Links", 12.0, SEMIBOLD) + 70.0;
        let right = l + w - PAD;
        let clear_w = if a.clips.is_empty() { 0.0 } else { self.buttons_right(right, TOP - 8.0, &[("Clear", None, Act::ClipClear, Style::Danger)]) };
        let seg_right = if a.clips.is_empty() { right } else { clear_w - 8.0 };
        self.segmented(seg_right - sw, TOP - 9.0, &seg, a.clip_filter as usize);
        self.field([x, TOP + 26.0, cw, 34.0], Field::ClipSearch, "Search what you copied", ic::SEARCH, Act::ClipSearchFocus, BLUE, false);
        let (y0, vh) = (TOP + 68.0, h - TOP - 80.0);
        if view.is_empty() {
            let (t, s) = match (total, a.clip_filter) {
                (0, _) => ("Copied text shows up here", "Copy anything: it's kept for this session"),
                (_, 1) => ("Nothing pinned", "Hover an item and pin it to keep it at the top"),
                (_, 2) => ("No links copied", ""),
                _ => ("No matches", ""),
            };
            return self.empty(l, y0, w, vh, ic::CLIPBOARD, t, s, None);
        }
        let stride = 44.0;
        let off = self.scroll(Page::Clipboard, vh, view.len() as f32 * stride - 4.0);
        self.push_clip([x - 4.0, y0, cw + 8.0, vh]);
        for (i, (text, pinned)) in view.iter().enumerate() {
            let y = y0 + i as f32 * stride - off;
            if y + 40.0 < y0 || y > y0 + vh {
                continue;
            }
            let act = Act::Clip(i);
            let hv = self.row_bg([x, y, cw, 40.0], Some(act), false).max(a.hov(Act::ClipPin(i)));
            let link = crate::app::is_link(text);
            g.icon(if link { ic::LINK } else if *pinned { ic::PIN } else { ic::DOC }, x + 20.0, y + 20.0, 13.0, if *pinned { ORANGE } else { DIM });
            let right_room = if hv > 0.01 { 80.0 } else { 20.0 };
            g.text(&one_line(text, 200), x + 40.0, y, cw - 40.0 - right_room, 40.0, 13.0, MEDIUM, Align::Left, if link { CYAN } else { hex(0xFFFFFF, 0.9) });
            if a.copied.is_some_and(|(j, _)| j == i) {
                g.icon(ic::CHECK, x + cw - 20.0, y + 20.0, 12.0, GREEN);
            } else if hv > 0.01 {
                faded(g, hv, || g.icon(ic::COPY, x + cw - 20.0, y + 20.0, 12.0, DIM));
            }
            if hv > 0.01 {
                self.mini(x + cw - 52.0, y + 20.0, if *pinned { ic::UNPIN } else { ic::PIN }, Act::ClipPin(i), DIM, if *pinned { "Unpin" } else { "Pin" });
            }
        }
        self.pop_clip();
        self.scrollbar(x + cw + 6.0, y0, vh, off, view.len() as f32 * stride - 4.0);
    }
}
