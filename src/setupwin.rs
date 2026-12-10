//! The setup window (install, update, uninstall, errors) in Piko's own look: the material,
//! palette, switch and type of Settings instead of a stock task dialog. Modal: `ask` returns once
//! a button, Esc or the close box is chosen. Mouse and keyboard (Tab, Space, Enter, Esc) both work.
//! `None` means the window couldn't start (no GPU path, e.g. some remote sessions): the caller then
//! falls back to the task dialog.

use std::cell::RefCell;
use std::time::Instant;
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED};
use windows::Win32::Graphics::Direct2D::ID2D1Geometry;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{MARGINS, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE, VK_RETURN, VK_SHIFT, VK_SPACE, VK_TAB};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::anim::{self, Spring};
use crate::gfx::*;
use crate::settings::{alpha, mix, pal, switch, Pal};

/// Content width and padding (DIPs).
const W: f32 = 440.0;
const PAD: f32 = 28.0;
const ICON: f32 = 52.0;
const FOOT: f32 = 76.0;
const T_ANIM: usize = 1;
/// Danger buttons (Uninstall) are red, like Windows' own.
const DANGER: Rgba = hex(0xC42B1C, 1.0);

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Check,
    Button(usize),
}

struct Win {
    hwnd: HWND,
    gfx: Gfx,
    scale: f32,
    h: f32,
    p: Pal,
    icon: Option<Image>,
    head: String,
    body: String,
    /// id, label, danger. The first is the primary (accent) button.
    buttons: Vec<(i32, String, bool)>,
    check: Option<(String, bool)>,
    knob: Spring,
    /// Hover per target: [check, buttons…].
    hover: Vec<Spring>,
    hot: Option<Hit>,
    press: Option<Hit>,
    focus: Option<Hit>,
    /// The keyboard was used: show the focus ring.
    keys: bool,
    hits: Vec<([f32; 4], Hit)>,
    done: Option<i32>,
    last: Instant,
}

thread_local! {
    static WIN: RefCell<Option<Win>> = const { RefCell::new(None) };
}

/// Shows the window and waits. Returns (chosen button id, or `IDCANCEL`; the check box's state).
pub fn ask(head: &str, body: &str, buttons: &[(i32, &str, bool)], check: Option<(&str, bool)>) -> Option<(i32, bool)> {
    let mut buttons: Vec<(i32, String, bool)> = buttons.iter().map(|(id, l, d)| (*id, (*l).to_string(), *d)).collect();
    if buttons.is_empty() {
        buttons.push((IDOK.0, "OK".into(), false));
    } else if buttons.len() == 1 {
        buttons.push((IDCANCEL.0, "Cancel".into(), false));
    }
    let hwnd = create()?;
    let gfx = match Gfx::new(hwnd, 1, 1) {
        Ok(g) => g,
        Err(_) => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return None;
        }
    };
    let scale = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0;
    let light = !crate::quick::dark_mode();
    let see_through = apply_material(hwnd, light) && crate::sys::transparency_enabled();
    let icon = app_mark((ICON * scale).ceil() as u32);
    let n = buttons.len();
    let win = Win {
        hwnd,
        gfx,
        scale,
        h: 0.0,
        p: pal(light, see_through),
        icon,
        head: head.into(),
        body: body.into(),
        buttons,
        check: check.map(|(t, on)| (t.to_string(), on)),
        knob: Spring::new(if check.is_some_and(|c| c.1) { 1.0 } else { 0.0 }, 0.002),
        hover: (0..=n).map(|_| Spring::new(0.0, 0.002)).collect(),
        hot: None,
        press: None,
        focus: Some(Hit::Button(0)),
        keys: false,
        hits: Vec::new(),
        done: None,
        last: Instant::now(),
    };
    WIN.with(|w| *w.borrow_mut() = Some(win));
    // Size the window to its content, centred on the work area, then show it.
    let h = WIN.with(|w| w.borrow().as_ref().map(measure)).unwrap_or(320.0);
    place(hwnd, scale, h);
    WIN.with(|w| {
        if let Some(w) = w.borrow_mut().as_mut() {
            w.h = h;
            let _ = w.gfx.resize((W * scale).round() as u32, (h * scale).round() as u32);
            draw(w);
        }
    });
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
    let mut msg = MSG::default();
    while WIN.with(|w| w.borrow().as_ref().is_some_and(|w| w.done.is_none())) {
        let r = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if r.0 <= 0 {
            if r.0 == 0 {
                unsafe { PostQuitMessage(msg.wParam.0 as i32) }; // keep the quit for the caller's loop
            }
            break;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    let win = WIN.with(|w| w.borrow_mut().take())?;
    unsafe {
        let _ = DestroyWindow(win.hwnd);
    }
    let checked = win.check.as_ref().is_some_and(|c| c.1);
    Some((win.done.unwrap_or(IDCANCEL.0), checked))
}

fn create() -> Option<HWND> {
    unsafe {
        let inst = GetModuleHandleW(None).ok()?;
        let class = w!("PikoSetup");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: crate::sys::app_icon().unwrap_or_default(),
            hIconSm: crate::sys::app_icon().unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc); // harmless if already registered
        let title = HSTRING::from(crate::APP_NAME);
        CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP, class, &title, WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX, CW_USEDEFAULT, CW_USEDEFAULT, 480, 360, None, None, Some(inst.into()), None).ok()
    }
}

/// Mica behind the client, a title bar in the app's theme. Whether the material took (Windows 11).
fn apply_material(hwnd: HWND, light: bool) -> bool {
    unsafe {
        let dark = windows::core::BOOL(!light as i32);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
        let ok = DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &DWMSBT_MAINWINDOW as *const _ as _, 4).is_ok();
        let _ = DwmExtendFrameIntoClientArea(hwnd, &MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 });
        ok
    }
}

fn place(hwnd: HWND, scale: f32, h: f32) {
    unsafe {
        let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut r = RECT { left: 0, top: 0, right: (W * scale).round() as i32, bottom: (h * scale).round() as i32 };
        let _ = AdjustWindowRectExForDpi(&mut r, style, false, WS_EX_NOREDIRECTIONBITMAP, (scale * 96.0) as u32);
        let mut wa = RECT::default();
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut wa as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        let (ww, wh) = (r.right - r.left, r.bottom - r.top);
        let _ = SetWindowPos(hwnd, None, wa.left + (wa.right - wa.left - ww) / 2, wa.top + (wa.bottom - wa.top - wh) / 2, ww, wh, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

/// The app icon as an image `px` wide (the setup window, Settings → About).
pub(crate) fn app_mark(px: u32) -> Option<Image> {
    let stream = unsafe { windows::Win32::UI::Shell::SHCreateMemStream(Some(crate::share::APP_ICON_PNG))? };
    let (w, h, px) = crate::sys::decode_stream(&stream, px.max(32))?;
    Some(Image::new(w, h, px))
}

// ---------------- layout ----------------

const TITLE: f32 = 20.0;
const BODY: f32 = 13.5;
const CHECK_H: f32 = 52.0;
const BTN_H: f32 = 36.0;

/// Body paragraphs, laid out top to bottom from `y`; returns the y after them.
fn paragraphs(g: &Gfx, body: &str, y: f32, c: Rgba, draw: bool) -> f32 {
    let mut y = y;
    for (i, para) in body.split("\n\n").filter(|p| !p.trim().is_empty()).enumerate() {
        if i > 0 {
            y += 10.0;
        }
        y += g.text_wrapped(para.trim(), PAD, y, W - 2.0 * PAD, BODY, REGULAR, c, draw);
    }
    y
}

/// Where the body starts: below the mark, the title and the version line.
const BODY_TOP: f32 = PAD + ICON + 18.0 + 28.0 + 22.0 + 14.0;

/// The whole window's height for this content (DIPs).
fn measure(w: &Win) -> f32 {
    let mut y = paragraphs(&w.gfx, &w.body, BODY_TOP, w.p.sub, false);
    if w.check.is_some() {
        y += 20.0 + CHECK_H;
    }
    (y + 28.0 + FOOT).ceil()
}

// ---------------- drawing ----------------

fn draw(w: &mut Win) {
    let mut hits = Vec::new();
    {
        let g = &w.gfx;
        if !g.begin(w.scale) {
            return;
        }
        let (p, sc, h) = (&w.p, w.scale, w.h);
        if let Some(geo) = g
            .geometry(|k| unsafe {
                k.BeginFigure(v2(0.0, 0.0), D2D1_FIGURE_BEGIN_FILLED);
                k.AddLine(v2(W * sc, 0.0));
                k.AddLine(v2(W * sc, h * sc));
                k.AddLine(v2(0.0, h * sc));
                k.EndFigure(D2D1_FIGURE_END_CLOSED);
            })
            .and_then(|p| windows::core::Interface::cast::<ID2D1Geometry>(&p).ok())
        {
            let _ = g.set_shape(&geo, p.base, 0.0);
        }
        let hv = |i: usize| w.hover.get(i).map_or(0.0, |s| s.value);

        // Mark, title, version, body.
        let mut y = PAD;
        match &w.icon {
            Some(img) => g.image(img, PAD, y, ICON, ICON, ICON * 0.225, 1.0),
            None => g.fill_rrect(PAD, y, ICON, ICON, ICON * 0.225, p.accent),
        }
        y += ICON + 18.0;
        g.text(&w.head, PAD, y, W - 2.0 * PAD, 28.0, TITLE, SEMIBOLD, Align::Left, p.text);
        y += 28.0;
        g.text(&format!("Version {}", crate::setup::VERSION), PAD, y, W - 2.0 * PAD, 22.0, 12.0, REGULAR, Align::Left, p.faint);
        y = paragraphs(g, &w.body, BODY_TOP, p.sub, true);

        // The option, as a Settings row: label left, switch right; the whole row toggles.
        if let Some((label, _)) = &w.check {
            y += 20.0;
            let r = [PAD, y, W - 2.0 * PAD, CHECK_H];
            let pressed = w.press == Some(Hit::Check);
            g.fill_rrect(r[0], r[1], r[2], r[3], 8.0, mix(p.card, mix(p.card, p.text, 0.08), hv(0)));
            g.stroke_rrect(r[0] + 0.5, r[1] + 0.5, r[2] - 1.0, r[3] - 1.0, 7.5, 1.0, p.card_line);
            g.text(label, r[0] + 16.0, r[1], r[2] - 90.0, r[3], BODY, REGULAR, Align::Left, p.text);
            switch(g, p, r[0] + r[2] - 16.0 - 38.0, r[1] + r[3] / 2.0, w.knob.value, hv(0), pressed, false);
            focus_ring(w, r, Hit::Check);
            hits.push((r, Hit::Check));
        }

        // Footer: a quieter band holding the buttons, the primary one first and filled.
        let fy = h - FOOT;
        g.fill_rect(0.0, fy, W, FOOT, if p.light { hex(0x000000, 0.025) } else { hex(0x000000, 0.18) });
        g.fill_rect(0.0, fy, W, 1.0, p.line);
        let n = w.buttons.len() as f32;
        let gap = 8.0;
        let bw = (W - 2.0 * PAD - gap * (n - 1.0)) / n;
        let mut x = PAD;
        let by = fy + (FOOT - BTN_H) / 2.0;
        for (i, (_, label, danger)) in w.buttons.iter().enumerate() {
            let r = [x, by, bw, BTN_H];
            let (k, pressed) = (hv(i + 1), w.press == Some(Hit::Button(i)));
            if i == 0 {
                let base = if *danger { DANGER } else { p.accent };
                let fill = if pressed { mix(base, hex(0x000000, 1.0), 0.12) } else { mix(base, hex(0xFFFFFF, 1.0), 0.08 * k) };
                g.fill_rrect(r[0], r[1], r[2], r[3], 6.0, fill);
                g.text(label, r[0], r[1], r[2], r[3], BODY, SEMIBOLD, Align::Center, hex(0xFFFFFF, if pressed { 0.85 } else { 1.0 }));
            } else {
                let fill = if pressed { p.ctl } else { mix(p.ctl, p.ctl_sel, 0.5 * k) };
                g.fill_rrect(r[0], r[1], r[2], r[3], 6.0, fill);
                g.stroke_rrect(r[0] + 0.5, r[1] + 0.5, r[2] - 1.0, r[3] - 1.0, 5.5, 1.0, p.card_line);
                g.text(label, r[0], r[1], r[2], r[3], BODY, MEDIUM, Align::Center, alpha(p.text, if pressed { 0.75 } else { 1.0 }));
            }
            focus_ring(w, r, Hit::Button(i));
            hits.push((r, Hit::Button(i)));
            x += bw + gap;
        }
        let _ = g.end();
    }
    w.hits = hits;
}

fn focus_ring(w: &Win, r: [f32; 4], h: Hit) {
    if w.keys && w.focus == Some(h) {
        w.gfx.stroke_rrect(r[0] - 3.0, r[1] - 3.0, r[2] + 6.0, r[3] + 6.0, 9.0, 2.0, w.p.text);
    }
}

// ---------------- input ----------------

fn hit_at(w: &Win, x: f32, y: f32) -> Option<Hit> {
    w.hits.iter().find(|(r, _)| x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3]).map(|h| h.1)
}

fn index(h: Hit) -> usize {
    match h {
        Hit::Check => 0,
        Hit::Button(i) => i + 1,
    }
}

/// Hover follows `hot`; springs run on a timer only while something moves.
fn set_hot(w: &mut Win, hot: Option<Hit>) {
    w.hot = hot;
    for (i, s) in w.hover.iter_mut().enumerate() {
        s.to(if hot.map(index) == Some(i) { 1.0 } else { 0.0 }, anim::HOVER);
    }
    animate(w);
}

fn animate(w: &mut Win) {
    w.last = Instant::now();
    unsafe {
        SetTimer(Some(w.hwnd), T_ANIM, 8, None);
    }
    draw(w);
}

fn activate(w: &mut Win, h: Hit) {
    match h {
        Hit::Check => {
            if let Some(c) = &mut w.check {
                c.1 = !c.1;
                w.knob.to(if c.1 { 1.0 } else { 0.0 }, anim::INTERACTIVE);
                animate(w);
            }
        }
        Hit::Button(i) => w.done = w.buttons.get(i).map(|b| b.0),
    }
}

/// Tab order: the option, then the buttons left to right.
fn order(w: &Win) -> Vec<Hit> {
    w.check.iter().map(|_| Hit::Check).chain((0..w.buttons.len()).map(Hit::Button)).collect()
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // A message sent while the window's state is borrowed (DestroyWindow, ReleaseCapture…) gets
    // Windows' default handling.
    let handled = WIN.with(|c| {
        let Ok(mut b) = c.try_borrow_mut() else { return None };
        let w = b.as_mut().filter(|w| w.hwnd == hwnd)?;
        let scale = w.scale;
        let pt = || ((lp.0 & 0xFFFF) as i16 as f32 / scale, ((lp.0 >> 16) & 0xFFFF) as i16 as f32 / scale);
        match msg {
            WM_MOUSEMOVE => {
                let (x, y) = pt();
                let h = hit_at(w, x, y);
                if h != w.hot {
                    set_hot(w, h);
                }
                let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                let _ = unsafe { TrackMouseEvent(&mut tme) };
                Some(LRESULT(0))
            }
            WM_MOUSELEAVE => {
                if w.press.is_none() {
                    set_hot(w, None);
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONDOWN => {
                let (x, y) = pt();
                w.press = hit_at(w, x, y);
                w.keys = false;
                if w.press.is_some() {
                    unsafe { SetCapture(hwnd) };
                }
                draw(w);
                Some(LRESULT(0))
            }
            WM_LBUTTONUP => {
                let (x, y) = pt();
                let (down, up) = (w.press.take(), hit_at(w, x, y));
                if let Some(h) = down.filter(|d| Some(*d) == up) {
                    w.focus = Some(h);
                    activate(w, h);
                }
                draw(w);
                Some(LRESULT(0))
            }
            WM_CAPTURECHANGED | WM_CANCELMODE => {
                if w.press.take().is_some() {
                    draw(w);
                }
                None
            }
            WM_KEYDOWN => {
                let key = wp.0 as u16;
                if key == VK_ESCAPE.0 {
                    w.done = Some(IDCANCEL.0);
                } else if key == VK_TAB.0 {
                    let o = order(w);
                    let back = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
                    let i = w.focus.and_then(|f| o.iter().position(|h| *h == f)).unwrap_or(0);
                    w.focus = o.get(if back { (i + o.len() - 1) % o.len() } else { (i + 1) % o.len() }).copied();
                    w.keys = true;
                    draw(w);
                } else if key == VK_RETURN.0 {
                    // Enter: the focused button, or the primary one when the option is focused.
                    let h = w.focus.filter(|f| matches!(f, Hit::Button(_))).unwrap_or(Hit::Button(0));
                    activate(w, h);
                } else if key == VK_SPACE.0 {
                    if let Some(h) = w.focus {
                        w.keys = true;
                        activate(w, h);
                    }
                }
                Some(LRESULT(0))
            }
            WM_TIMER if wp.0 == T_ANIM => {
                let now = Instant::now();
                let dt = (now - w.last).as_secs_f32().min(0.05);
                w.last = now;
                w.knob.step(dt);
                for s in w.hover.iter_mut() {
                    s.step(dt);
                }
                if w.knob.settled() && w.hover.iter().all(Spring::settled) {
                    unsafe {
                        let _ = KillTimer(Some(hwnd), T_ANIM);
                    }
                }
                draw(w);
                Some(LRESULT(0))
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                unsafe {
                    BeginPaint(hwnd, &mut ps);
                    let _ = EndPaint(hwnd, &ps);
                }
                draw(w);
                Some(LRESULT(0))
            }
            WM_DPICHANGED => {
                w.scale = ((wp.0 & 0xFFFF) as f32 / 96.0).max(1.0);
                w.icon = app_mark((ICON * w.scale).ceil() as u32);
                // SAFETY: for WM_DPICHANGED, lParam points at the suggested window RECT.
                let r = unsafe { *(lp.0 as *const RECT) };
                unsafe {
                    let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                }
                let _ = w.gfx.resize((W * w.scale).round() as u32, (w.h * w.scale).round() as u32);
                draw(w);
                Some(LRESULT(0))
            }
            WM_CLOSE => {
                w.done = Some(IDCANCEL.0);
                Some(LRESULT(0))
            }
            _ => None,
        }
    });
    handled.unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, msg, wp, lp) })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The setup window for a first install and for the uninstall question, saved as
    /// `setup-install.png` and `setup-uninstall.png` in `PIKO_SHOTS`. Closes itself with Esc.
    #[test]
    #[ignore = "shows a window for a moment"]
    fn native_setup_window_shot() {
        let Some(dir) = std::env::var_os("PIKO_SHOTS") else { return };
        let _ = unsafe { windows::Win32::System::Ole::OleInitialize(None) };
        let shots: [(&str, &str, &str, Vec<(i32, &str, bool)>, Option<(&str, bool)>); 2] = [
            (
                "setup-install.png",
                "Install Piko",
                "A Dynamic Island, dock and menu bar for Windows.\n\nPiko installs for your account only, so no administrator is needed. Remove it anytime from Settings → Apps.",
                vec![(100, "Install", false), (101, "Run without installing", false)],
                Some(("Start Piko when I sign in", true)),
            ),
            (
                "setup-uninstall.png",
                "Uninstall Piko?",
                "Piko, its Start menu shortcut and its start-with-Windows entry are removed. The Windows taskbar comes back if the dock had hidden it.",
                vec![(102, "Uninstall", true)],
                Some(("Also delete my settings, dock and history", false)),
            ),
        ];
        for (file, head, body, buttons, check) in shots {
            let path = std::path::PathBuf::from(&dir).join(file);
            // Capture once it's up, then press Esc through its own window procedure.
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(900));
                let h = unsafe { FindWindowW(w!("PikoSetup"), None) }.unwrap_or_default();
                let mut r = RECT::default();
                let _ = unsafe { DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as _, std::mem::size_of::<RECT>() as u32) };
                let (w, h2) = (r.right - r.left, r.bottom - r.top);
                if let Some(mut px) = crate::ocr::grab(r.left, r.top, w, h2) {
                    px.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 255);
                    let _ = std::fs::write(&path, crate::sys::png_bytes(w as u32, h2 as u32, &px).unwrap());
                }
                let _ = unsafe { PostMessageW(Some(h), WM_KEYDOWN, WPARAM(VK_ESCAPE.0 as usize), LPARAM(0)) };
            });
            let (id, _) = ask(head, body, &buttons, check).expect("the window starts");
            assert_eq!(id, IDCANCEL.0, "Esc cancels");
        }
    }
}
