//! Smart OCR (Ctrl+Alt+T): freeze the monitor under the cursor, drag a box,
//! and the text inside goes to the clipboard. Recognition is Windows' own
//! offline engine (Windows.Media.Ocr), so nothing leaves the PC.
//!
//! The overlay is a plain GDI popup showing a dimmed snapshot with the
//! selection left bright. The recognised text comes back as `WM_APP_OCR`.

use std::cell::RefCell;
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

struct Shot {
    hwnd: HWND,
    mon: RECT,
    /// Top-down BGRA pixels of the snapshot, and a dimmed copy for the backdrop.
    px: Vec<u8>,
    dim: Vec<u8>,
    drag: Option<(POINT, POINT)>,
}

thread_local!(static SHOT: RefCell<Option<Shot>> = const { RefCell::new(None) });

/// Begin a capture on the monitor under the cursor. No-op if one is already open.
pub fn start() {
    if SHOT.with(|s| s.borrow().is_some()) {
        return;
    }
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let r = mi.rcMonitor;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let Some(px) = grab(r.left, r.top, w, h) else { return };
        let dim: Vec<u8> = px.as_chunks::<4>().0.iter().flat_map(|p| [(p[0] as u16 * 9 / 20) as u8, (p[1] as u16 * 9 / 20) as u8, (p[2] as u16 * 9 / 20) as u8, 255]).collect();

        let inst = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            lpszClassName: w!("PikoOcr"),
            hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let Ok(hwnd) = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, w!("PikoOcr"), w!("Piko text capture"), WS_POPUP, r.left, r.top, w, h, None, None, Some(inst.into()), None) else {
            return;
        };
        SHOT.with(|s| *s.borrow_mut() = Some(Shot { hwnd, mon: r, px, dim, drag: None }));
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
    }
}

/// Screen pixels (top-down BGRA) of a rectangle in physical coordinates. Also the genie's copy of
/// a window that is minimizing (`dock::flight`).
pub fn grab(x: i32, y: i32, w: i32, h: i32) -> Option<Vec<u8>> {
    grab_with(x, y, w, h, true)
}

/// `grab`, with layered windows (`CAPTUREBLT`) or without. Without is cheaper and never makes the
/// pointer flicker; it suits a rectangle that only an ordinary window covers.
pub fn grab_with(x: i32, y: i32, w: i32, h: i32, layered: bool) -> Option<Vec<u8>> {
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bmp.into());
        let rop = if layered { SRCCOPY | CAPTUREBLT } else { SRCCOPY };
        let ok = BitBlt(mem, 0, 0, w, h, Some(screen), x, y, rop).is_ok();
        let mut px = vec![0u8; (w * h * 4) as usize];
        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() },
            ..Default::default()
        };
        let lines = GetDIBits(mem, bmp, 0, h as u32, Some(px.as_mut_ptr() as _), &mut bi, DIB_RGB_COLORS);
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        (ok && lines == h).then_some(px)
    }
}

fn norm(a: POINT, b: POINT) -> RECT {
    RECT { left: a.x.min(b.x), top: a.y.min(b.y), right: a.x.max(b.x), bottom: a.y.max(b.y) }
}

fn close() {
    if let Some(s) = SHOT.with(|s| s.borrow_mut().take()) {
        unsafe {
            let _ = ReleaseCapture();
            let _ = DestroyWindow(s.hwnd);
        }
    }
}

/// Crop the selection out of the snapshot and recognise it on a worker thread.
fn finish(sel: RECT) {
    let Some(s) = SHOT.with(|s| s.borrow_mut().take()) else { return };
    unsafe {
        let _ = ReleaseCapture();
        let _ = DestroyWindow(s.hwnd);
    }
    let full_w = s.mon.right - s.mon.left;
    let full_h = s.mon.bottom - s.mon.top;
    let sel = RECT { left: sel.left.clamp(0, full_w), top: sel.top.clamp(0, full_h), right: sel.right.clamp(0, full_w), bottom: sel.bottom.clamp(0, full_h) };
    let (w, h) = (sel.right - sel.left, sel.bottom - sel.top);
    if w < 6 || h < 6 {
        return; // a click, not a box
    }
    let mut crop = Vec::with_capacity((w * h * 4) as usize);
    for y in sel.top..sel.bottom {
        let row = (y as usize * full_w as usize + sel.left as usize) * 4;
        crop.extend_from_slice(&s.px[row..row + w as usize * 4]);
    }
    std::thread::spawn(move || {
        let text = recognize(crop, w as u32, h as u32).unwrap_or_default();
        crate::sys::post(crate::sys::WM_APP_OCR, text);
    });
}

/// Windows.Media.Ocr on BGRA pixels. Small text is upscaled 2× first (much better accuracy).
pub fn recognize(px: Vec<u8>, w: u32, h: u32) -> windows::core::Result<String> {
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
    }
    let mut px = px;
    for p in px.as_chunks_mut::<4>().0 {
        p[3] = 255; // GDI leaves alpha at 0; the engine would read that as transparent
    }
    let (px, w, h) = if h < 48 { (upscale2(&px, w, h), w * 2, h * 2) } else { (px, w, h) };
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()?;
    let max = OcrEngine::MaxImageDimension()?;
    if w > max || h > max {
        return Ok(String::new()); // larger than the engine accepts
    }
    let bmp = SoftwareBitmap::Create(BitmapPixelFormat::Bgra8, w as i32, h as i32)?;
    let buf = windows::Security::Cryptography::CryptographicBuffer::CreateFromByteArray(&px)?;
    bmp.CopyFromBuffer(&buf)?;
    let result = engine.RecognizeAsync(&bmp)?.join()?;
    let lines: Vec<String> = result.Lines()?.into_iter().filter_map(|l| l.Text().ok()).map(|t| t.to_string()).collect();
    Ok(lines.join("\n"))
}

fn upscale2(px: &[u8], w: u32, h: u32) -> Vec<u8> {
    let (w, h) = (w as usize, h as usize);
    let mut out = vec![0u8; w * h * 16];
    for y in 0..h * 2 {
        for x in 0..w * 2 {
            let s = ((y / 2) * w + x / 2) * 4;
            let d = (y * w * 2 + x) * 4;
            out[d..d + 4].copy_from_slice(&px[s..s + 4]);
        }
    }
    out
}

fn paint(hwnd: HWND) {
    SHOT.with(|s| {
        let s = s.borrow();
        let Some(s) = s.as_ref() else { return };
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            let (w, h) = (s.mon.right - s.mon.left, s.mon.bottom - s.mon.top);
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() },
                ..Default::default()
            };
            // Back buffer: dimmed snapshot, the selection undimmed, a thin white frame and a hint.
            let mem = CreateCompatibleDC(Some(dc));
            let bmp = CreateCompatibleBitmap(dc, w, h);
            let old = SelectObject(mem, bmp.into());
            SetDIBitsToDevice(mem, 0, 0, w as u32, h as u32, 0, 0, 0, h as u32, s.dim.as_ptr() as _, &bi, DIB_RGB_COLORS);
            if let Some((a, b)) = s.drag {
                let r = norm(a, b);
                StretchDIBits(mem, r.left, r.top, r.right - r.left, r.bottom - r.top, r.left, h - r.bottom, r.right - r.left, r.bottom - r.top, Some(s.px.as_ptr() as _), &bi, DIB_RGB_COLORS, SRCCOPY);
                let pen = CreatePen(PS_SOLID, 2, COLORREF(0x00FFFFFF));
                let oldp = SelectObject(mem, pen.into());
                let oldb = SelectObject(mem, GetStockObject(NULL_BRUSH));
                let _ = Rectangle(mem, r.left - 1, r.top - 1, r.right + 1, r.bottom + 1);
                SelectObject(mem, oldb);
                SelectObject(mem, oldp);
                let _ = DeleteObject(pen.into());
            } else {
                SetBkMode(mem, TRANSPARENT);
                SetTextColor(mem, COLORREF(0x00FFFFFF));
                let mut hint: Vec<u16> = "Drag over the text to copy it  ·  Esc to cancel".encode_utf16().collect();
                let mut rc = RECT { left: 0, top: h / 2 - 20, right: w, bottom: h / 2 + 20 };
                DrawTextW(mem, &mut hint, &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            }
            let _ = BitBlt(dc, 0, 0, w, h, Some(mem), 0, 0, SRCCOPY);
            SelectObject(mem, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem);
            let _ = EndPaint(hwnd, &ps);
        }
    });
}

fn pt(lp: LPARAM) -> POINT {
    POINT { x: (lp.0 & 0xFFFF) as i16 as i32, y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32 }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONDOWN => {
            let p = pt(lp);
            SHOT.with(|s| {
                if let Some(s) = s.borrow_mut().as_mut() {
                    s.drag = Some((p, p));
                }
            });
            unsafe {
                SetCapture(hwnd);
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let p = pt(lp);
            let moved = SHOT.with(|s| match s.borrow_mut().as_mut() {
                Some(Shot { drag: Some((_, b)), .. }) => {
                    *b = p;
                    true
                }
                _ => false,
            });
            if moved {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let sel = SHOT.with(|s| s.borrow().as_ref().and_then(|s| s.drag).map(|(a, _)| norm(a, pt(lp))));
            match sel {
                Some(r) => finish(r),
                None => close(),
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            close();
            LRESULT(0)
        }
        WM_KEYDOWN if wp.0 as u16 == VK_ESCAPE.0 => {
            close();
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn upscale_doubles_each_pixel() {
        let px = vec![1, 2, 3, 255, 4, 5, 6, 255];
        let out = super::upscale2(&px, 2, 1);
        assert_eq!(out.len(), 2 * 2 * 2 * 4);
        assert_eq!(&out[0..8], &[1, 2, 3, 255, 1, 2, 3, 255]);
        assert_eq!(&out[16..24], &[1, 2, 3, 255, 1, 2, 3, 255]); // second row repeats the first
    }

    #[test]
    fn norm_orders_corners() {
        use windows::Win32::Foundation::POINT;
        let r = super::norm(POINT { x: 50, y: 9 }, POINT { x: 10, y: 30 });
        assert_eq!((r.left, r.top, r.right, r.bottom), (10, 9, 50, 30));
    }

    /// The real offline engine reads text rendered with GDI.
    #[test]
    fn reads_rendered_text() {
        use windows::Win32::Graphics::Gdi::*;
        let (w, h) = (420, 60);
        let px = unsafe {
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let bmp = CreateCompatibleBitmap(screen, w, h);
            let old = SelectObject(mem, bmp.into());
            let white = CreateSolidBrush(windows::Win32::Foundation::COLORREF(0x00FFFFFF));
            FillRect(mem, &windows::Win32::Foundation::RECT { left: 0, top: 0, right: w, bottom: h }, white);
            let font = CreateFontW(36, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, windows::core::w!("Segoe UI"));
            let oldf = SelectObject(mem, font.into());
            SetBkMode(mem, TRANSPARENT);
            let mut t: Vec<u16> = "Hello Piko 2026".encode_utf16().collect();
            let mut rc = windows::Win32::Foundation::RECT { left: 10, top: 8, right: w, bottom: h };
            DrawTextW(mem, &mut t, &mut rc, DT_LEFT | DT_SINGLELINE);
            let mut px = vec![0u8; (w * h * 4) as usize];
            let mut bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() },
                ..Default::default()
            };
            GetDIBits(mem, bmp, 0, h as u32, Some(px.as_mut_ptr() as _), &mut bi, DIB_RGB_COLORS);
            SelectObject(mem, oldf);
            SelectObject(mem, old);
            let _ = DeleteObject(font.into());
            let _ = DeleteObject(white.into());
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            px
        };
        let text = super::recognize(px, w as u32, h as u32).expect("ocr engine");
        assert!(text.contains("Hello") && text.contains("Piko"), "got {text:?}");
    }
}
