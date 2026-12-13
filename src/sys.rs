//! OS integrations. Every source is event-driven: callbacks that arrive on OS
//! threads only `PostMessageW` to the UI thread, which owns all state.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use windows::core::{Interface, Ref, Result, BOOL, GUID, HSTRING, PCWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::{GetLocaleInfoEx, LCIDToLocaleName, LOCALE_SNATIVELANGUAGENAME};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::Media::Audio::Endpoints::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::*;
use windows::Win32::System::Power::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemServices::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::implement;

// ---------------- messaging ----------------

pub static HWND_RAW: AtomicIsize = AtomicIsize::new(0);

pub const WM_APP_MEDIA: u32 = WM_APP + 1; // Box<Option<media::Snap>>
pub const WM_APP_ART: u32 = WM_APP + 2; // Box<Decoded>
pub const WM_APP_VOLUME: u32 = WM_APP + 3; // wp = level*1000, lp = muted
pub const WM_APP_DEVICE: u32 = WM_APP + 4; // default output changed
pub const WM_APP_NET: u32 = WM_APP + 5; // Box<Net>
pub const WM_APP_CAPS: u32 = WM_APP + 6;
pub const WM_APP_LANG: u32 = WM_APP + 7;
pub const WM_APP_FG: u32 = WM_APP + 8; // wp = 1 if foreground changed
pub const WM_APP_THUMB: u32 = WM_APP + 9; // Box<Decoded>
pub const WM_APP_LYRICS: u32 = WM_APP + 10; // Box<lyrics::Lyrics>
pub const WM_APP_DRAG: u32 = WM_APP + 11; // wp = 1 enter / 2 over (lp = client point) / 0 leave
pub const WM_APP_DROP: u32 = WM_APP + 12; // Box<Vec<String>>
pub const WM_APP_NOTES: u32 = WM_APP + 13; // Box<notify::Batch>
pub const WM_APP_PRIVACY: u32 = WM_APP + 14; // Box<Privacy>
pub const WM_APP_PHONE: u32 = WM_APP + 18; // Box<share::Incoming>
pub const WM_APP_ASK: u32 = WM_APP + 21; // Box<ask::Reply>
pub const WM_APP_KEYCHECK: u32 = WM_APP + 22; // Box<String>
pub const WM_APP_CAL: u32 = WM_APP + 23; // Box<Option<Vec<calendar::Event>>>
pub const WM_APP_CONVERTED: u32 = WM_APP + 24; // Box<Option<String>>: new file
pub const WM_APP_LS: u32 = WM_APP + 27; // Box<localsend::Event>
pub const WM_APP_KDE: u32 = WM_APP + 28; // Box<kdeconnect::Event>
pub const WM_APP_SHOT: u32 = WM_APP + 29; // Box<String>: a new screenshot file
pub const WM_APP_QUICK: u32 = WM_APP + 30; // Box<quick::Radios>
pub const WM_APP_TRAY: u32 = WM_APP + 31; // Box<Vec<tray::TrayIcon>>
pub const WM_APP_TRAYICON: u32 = WM_APP + 32; // Piko's own notification-area icon callbacks
pub const WM_APP_CONN: u32 = WM_APP + 33; // Box<conn::ConnEvent>
pub const WM_APP_TRAY_MENU_END: u32 = WM_APP + 34;
pub const WM_APP_QS: u32 = WM_APP + 35; // Box<quickshare::Event>
pub const WM_APP_SMB: u32 = WM_APP + 36; // Box<Result<bool, String>>: iPhone share set up (true) / removed (false)
pub const WM_APP_SMBFILE: u32 = WM_APP + 37; // Box<String>: a file the iPhone put in Inbox
pub const WM_APP_OCR: u32 = WM_APP + 19; // Box<String>: recognised text (may be empty)
pub const WM_APP_DEVICE_ON: u32 = WM_APP + 17; // Box<String>: endpoint id that became active
pub const WM_APP_APPS: u32 = WM_APP + 38; // Box<Vec<launcher::AppEntry>>
pub const WM_APP_SYS: u32 = WM_APP + 39; // Box<sysmon::Sample>
pub const WM_APP_SERVERS: u32 = WM_APP + 40; // Box<Vec<sysmon::Server>>
pub const WM_APP_DOWNLOADS: u32 = WM_APP + 41; // Box<downloads::Snapshot>
pub const WM_APP_RUN: u32 = WM_APP + 42; // Box<runner::Finished>
pub const WM_APP_UPDATE: u32 = WM_APP + 96; // setup::state() changed
pub const WM_APP_MIXER: u32 = WM_APP + 43; // Box<Vec<MixerApp>>
pub const WM_APP_PICKED: u32 = WM_APP + 44; // Box<Vec<String>>: files chosen in the Open dialog

pub fn hwnd() -> HWND {
    HWND(HWND_RAW.load(Ordering::Relaxed) as *mut _)
}

pub fn post_raw(msg: u32, wp: usize, lp: isize) {
    unsafe {
        let _ = PostMessageW(Some(hwnd()), msg, WPARAM(wp), LPARAM(lp));
    }
}

pub fn post<T: Send + 'static>(msg: u32, v: T) {
    let p = Box::into_raw(Box::new(v));
    unsafe {
        if PostMessageW(Some(hwnd()), msg, WPARAM(0), LPARAM(p as isize)).is_err() {
            drop(Box::from_raw(p));
        }
    }
}

/// # Safety
/// `lp` must come from `post::<T>` with the same `T`.
pub unsafe fn take<T>(lp: LPARAM) -> Box<T> {
    unsafe { Box::from_raw(lp.0 as *mut T) }
}

// ---------------- images ----------------

pub struct Decoded {
    pub key: u64,
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

pub fn com_mta() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

fn wic() -> Option<IWICImagingFactory> {
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok() }
}

/// Scale to fit `max` px and convert to premultiplied BGRA.
fn wic_pixels(f: &IWICImagingFactory, src: &IWICBitmapSource, max: u32) -> Option<(u32, u32, Vec<u8>)> {
    unsafe {
        let (mut w, mut h) = (0, 0);
        src.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        let s = (max as f32 / w.max(h) as f32).min(1.0);
        let (tw, th) = (((w as f32 * s).round() as u32).max(1), ((h as f32 * s).round() as u32).max(1));
        let premultiplied = |src: &IWICBitmapSource| -> Option<IWICBitmapSource> {
            let conv = f.CreateFormatConverter().ok()?;
            conv.Initialize(src, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
            conv.cast().ok()
        };
        // Straight alpha is premultiplied before scaling: scaled first, the colour hidden in clear
        // pixels bleeds into the edges.
        let straight = src.GetPixelFormat().is_ok_and(|p| p == GUID_WICPixelFormat32bppBGRA);
        let src = if straight { premultiplied(src)? } else { src.clone() };
        let scaler = f.CreateBitmapScaler().ok()?;
        scaler.Initialize(&src, tw, th, WICBitmapInterpolationModeHighQualityCubic).ok()?;
        let mut px = vec![0u8; (tw * th * 4) as usize];
        premultiplied(&scaler.cast().ok()?)?.CopyPixels(std::ptr::null(), tw * 4, &mut px).ok()?;
        // The cubic filter overshoots: no colour may end up above its alpha (it would glow).
        for p in px.as_chunks_mut::<4>().0 {
            for c in 0..3 {
                p[c] = p[c].min(p[3]);
            }
        }
        Some((tw, th, px))
    }
}

/// Images Windows can decode (HEIC/WebP need their codecs, which most PCs have).
pub fn is_image(path: &str) -> bool {
    let ext = std::path::Path::new(path).extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "bmp" | "gif" | "tif" | "tiff" | "webp" | "heic" | "heif" | "ico" | "jxr")
}

/// Next to `src`, same name, new extension; never overwrites ("photo (2).jpg").
fn sibling(src: &str, ext: &str) -> std::path::PathBuf {
    let p = std::path::Path::new(src);
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "image".into());
    let dir = p.parent().map(|d| d.to_path_buf()).unwrap_or_default();
    let first = dir.join(format!("{stem}.{ext}"));
    if !first.exists() {
        return first;
    }
    (2..1000).map(|n| dir.join(format!("{stem} ({n}).{ext}"))).find(|p| !p.exists()).unwrap_or(first)
}

/// Re-encode an image as PNG or JPEG with Windows' own codecs. Returns the new file.
pub fn convert_image(src: &str, to_png: bool) -> Option<String> {
    let f = wic()?;
    let dest = sibling(src, if to_png { "png" } else { "jpg" });
    let ok = (|| -> Option<()> {
        unsafe {
            let dec = f.CreateDecoderFromFilename(&windows::core::HSTRING::from(src), None, windows::Win32::Foundation::GENERIC_READ, WICDecodeMetadataCacheOnDemand).ok()?;
            let frame = dec.GetFrame(0).ok()?;
            // JPEG has no transparency: flatten to 24-bit; PNG keeps alpha.
            let fmt = if to_png { GUID_WICPixelFormat32bppBGRA } else { GUID_WICPixelFormat24bppBGR };
            let conv = f.CreateFormatConverter().ok()?;
            conv.Initialize(&frame, &fmt, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
            let (mut w, mut h) = (0, 0);
            conv.GetSize(&mut w, &mut h).ok()?;
            let stream = f.CreateStream().ok()?;
            stream.InitializeFromFilename(&windows::core::HSTRING::from(dest.as_os_str()), windows::Win32::Foundation::GENERIC_WRITE.0).ok()?;
            let enc = f.CreateEncoder(if to_png { &GUID_ContainerFormatPng } else { &GUID_ContainerFormatJpeg }, std::ptr::null()).ok()?;
            enc.Initialize(&stream, WICBitmapEncoderNoCache).ok()?;
            let mut fe = None;
            let mut props = None;
            enc.CreateNewFrame(&mut fe, &mut props).ok()?;
            let fe = fe?;
            fe.Initialize(props.as_ref()).ok()?;
            fe.SetSize(w, h).ok()?;
            let mut pf = fmt;
            fe.SetPixelFormat(&mut pf).ok()?;
            fe.WriteSource(&conv, std::ptr::null()).ok()?;
            fe.Commit().ok()?;
            enc.Commit().ok()?;
            Some(())
        }
    })();
    if ok.is_none() {
        let _ = std::fs::remove_file(&dest); // no half-written files
        return None;
    }
    Some(dest.to_string_lossy().into_owned())
}

/// Open Explorer with the file selected.
pub fn reveal(path: &str) {
    use windows::Win32::UI::Shell::ShellExecuteW;
    let args = windows::core::HSTRING::from(format!("/select,\"{path}\""));
    unsafe {
        let _ = ShellExecuteW(None, windows::core::w!("open"), windows::core::w!("explorer.exe"), &args, None, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL);
    }
}

pub fn decode_stream(stream: &IStream, max: u32) -> Option<(u32, u32, Vec<u8>)> {
    let f = wic()?;
    unsafe {
        let dec = f.CreateDecoderFromStream(stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand).ok()?;
        let frame = dec.GetFrame(0).ok()?;
        wic_pixels(&f, &frame.cast().ok()?, max)
    }
}

/// Decoded premultiplied BGRA: (width, height, pixels).
pub type Pixels = (u32, u32, Vec<u8>);

/// Decode an image file's bytes (any WIC format; for multi-image files such as ICO, the largest
/// frame) → (original width, original height, scaled-to-fit-`max` premultiplied BGRA).
pub fn decode_largest(bytes: &[u8], max: u32) -> Option<(u32, u32, Pixels)> {
    let f = wic()?;
    unsafe {
        let stream = SHCreateMemStream(Some(bytes))?;
        let dec = f.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand).ok()?;
        let n = dec.GetFrameCount().ok()?.min(64);
        let mut best: Option<(u32, u32, IWICBitmapFrameDecode)> = None;
        for i in 0..n {
            let Ok(fr) = dec.GetFrame(i) else { continue };
            let (mut w, mut h) = (0, 0);
            if fr.GetSize(&mut w, &mut h).is_ok() && best.as_ref().is_none_or(|b| w * h > b.0 * b.1) {
                best = Some((w, h, fr));
            }
        }
        let (w, h, fr) = best?;
        Some((w, h, wic_pixels(&f, &fr.cast().ok()?, max)?))
    }
}

/// Opaque BGRA pixels as PNG bytes (lossless), in memory. Decode with `decode_largest`.
pub fn png_bytes(w: u32, h: u32, px: &[u8]) -> Option<Vec<u8>> {
    use windows::Win32::System::Com::{STATFLAG_NONAME, STATSTG, STREAM_SEEK_SET};
    let f = wic()?;
    unsafe {
        let stream = SHCreateMemStream(None)?;
        let bmp = f.CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat32bppBGRA, w * 4, px).ok()?;
        let enc = f.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null()).ok()?;
        enc.Initialize(&stream, WICBitmapEncoderNoCache).ok()?;
        let (mut fe, mut props) = (None, None);
        enc.CreateNewFrame(&mut fe, &mut props).ok()?;
        let fe = fe?;
        fe.Initialize(props.as_ref()).ok()?;
        fe.SetSize(w, h).ok()?;
        let mut pf = GUID_WICPixelFormat32bppBGRA;
        fe.SetPixelFormat(&mut pf).ok()?;
        fe.WriteSource(&bmp, std::ptr::null()).ok()?;
        fe.Commit().ok()?;
        enc.Commit().ok()?;
        let mut st = STATSTG::default();
        stream.Stat(&mut st, STATFLAG_NONAME).ok()?;
        stream.Seek(0, STREAM_SEEK_SET, None).ok()?;
        let mut out = vec![0u8; st.cbSize as usize];
        let mut read = 0u32;
        stream.Read(out.as_mut_ptr().cast(), out.len() as u32, Some(&mut read)).ok().ok()?;
        out.truncate(read as usize);
        Some(out)
    }
}

/// Shell thumbnail (or icon) for a file, decoded off the UI thread.
pub fn spawn_thumb(key: u64, path: String) {
    spawn_thumbs(vec![(key, path)]);
}

/// Many thumbnails (shelf at start, app icons): one thread, one after another.
pub fn spawn_thumbs(items: Vec<(u64, String)>) {
    if items.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        com_mta();
        for (key, path) in items {
            if let Some((w, h, px)) = thumb(&path, 96) {
                post(WM_APP_THUMB, Decoded { key, w, h, px });
            }
        }
    });
}

/// Icons (never content previews) at most `size` pixels, for the dock. One that can't be had right
/// now (its app is being updated) is posted empty, so it is asked for again.
pub fn spawn_icons(items: Vec<(u64, String)>, size: i32) {
    if items.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        com_mta();
        for (key, path) in items {
            // Image files (a picture kept on the dock) are drawn as themselves, not as their file-type icon.
            let image = std::path::Path::new(&path).extension().is_some_and(|x| ["png", "jpg", "jpeg", "bmp", "ico"].iter().any(|e| x.eq_ignore_ascii_case(e)));
            let got = if image { thumb(&path, size) } else { app_logo(&path, size) };
            let (w, h, px) = got.unwrap_or_default();
            post(WM_APP_THUMB, Decoded { key, w, h, px });
        }
    });
}

/// The biggest icon programs ship.
const ICON_ART: i32 = 256;

/// An app's own icon at most `size` px, cropped to what shows (icons come on canvases with margins
/// of their own), so all of them draw the same size. Made from the full-size art in one step: what
/// the shell scales down itself is rougher, and cropping that leaves too few pixels. Blocking.
/// ICONONLY matters: without it Store apps whose assets lack the requested size come back as a
/// 44 px plate with no alpha.
pub fn app_logo(path: &str, size: i32) -> Option<(u32, u32, Vec<u8>)> {
    let path = crate::dock::apps::current(path);
    let big = thumb_flags(&path, ICON_ART, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK)?;
    let (w, h, px) = if lost_on_canvas(&big) { thumb_flags(&path, 48, SIIGBF_ICONONLY).unwrap_or(big) } else { big };
    let (w, h, px) = crate::app::normalize_icon(w, h, &px);
    resized(w, h, &px, size as u32)
}

/// Premultiplied BGRA pixels scaled to fit `max` px (never up).
pub fn resized(w: u32, h: u32, px: &[u8], max: u32) -> Option<(u32, u32, Vec<u8>)> {
    let f = wic()?;
    let art = unsafe { f.CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat32bppPBGRA, w * 4, px) }.ok()?;
    wic_pixels(&f, &art.cast().ok()?, max)
}

/// A program without big art comes back at its 48 px or less in the middle of the big canvas, with
/// a thin frame around the edge.
fn lost_on_canvas((w, h, px): &(u32, u32, Vec<u8>)) -> bool {
    const FRAME: u32 = 6;
    const SMALL: u32 = 32; // half of 64
    *w >= 128
        && *h >= 128
        && px.as_chunks::<4>().0.iter().enumerate().all(|(i, p)| {
            let (x, y) = (i as u32 % w, i as u32 / w);
            p[3] <= 8 || x.min(y).min(w - 1 - x).min(h - 1 - y) < FRAME || (x.abs_diff(w / 2) <= SMALL && y.abs_diff(h / 2) <= SMALL)
        })
}

/// An image (or any file's shell thumbnail) as BGRA pixels, at most `size` px. Blocking.
pub fn image_pixels(path: &str, size: i32) -> Option<(u32, u32, Vec<u8>)> {
    thumb(path, size)
}

fn thumb(path: &str, size: i32) -> Option<(u32, u32, Vec<u8>)> {
    thumb_flags(path, size, SIIGBF_BIGGERSIZEOK)
}

fn thumb_flags(path: &str, size: i32, flags: SIIGBF) -> Option<(u32, u32, Vec<u8>)> {
    // The shell's parser wants backslashes (paths from some apps and scripts use '/').
    let path = if path.starts_with("shell:") { path.to_string() } else { path.replace('/', "\\") };
    unsafe {
        let fac: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(path.as_str()), None).ok()?;
        let hbmp = fac.GetImage(SIZE { cx: size, cy: size }, flags).ok()?;
        let f = wic();
        let out = f.as_ref().and_then(|f| {
            let load = |alpha| f.CreateBitmapFromHBITMAP(hbmp, HPALETTE::default(), alpha).ok();
            let raw = load(WICBitmapUsePremultipliedAlpha)?;
            let (mut w, mut h) = (0, 0);
            raw.GetSize(&mut w, &mut h).ok()?;
            let mut px = vec![0u8; (w * h * 4) as usize];
            raw.CopyPixels(std::ptr::null(), w * 4, &mut px).ok()?;
            let alpha = alpha_kind(&px, flags.contains(SIIGBF_ICONONLY));
            let bmp = if alpha == WICBitmapUsePremultipliedAlpha { raw } else { load(alpha)? };
            wic_pixels(f, &bmp.cast().ok()?, size as u32)
        });
        let _ = DeleteObject(hbmp.into());
        out
    }
}

/// How the shell's bitmap holds its alpha, which it doesn't say: icons always straight (taken as
/// premultiplied, their soft edges turn into bright, jagged ones), thumbnails either way (a colour
/// above its alpha is only possible straight), opaque ones often with alpha 0 everywhere.
fn alpha_kind(px: &[u8], icon: bool) -> WICBitmapAlphaChannelOption {
    let px = px.as_chunks::<4>().0;
    if px.iter().all(|p| p[3] == 0) {
        WICBitmapIgnoreAlpha
    } else if icon || px.iter().any(|p| p[0].max(p[1]).max(p[2]) > p[3].saturating_add(2)) {
        WICBitmapUseAlpha
    } else {
        WICBitmapUsePremultipliedAlpha
    }
}

/// An icon's pixels (premultiplied BGRA), at most `max` px a side: a copy, so the caller may
/// destroy the icon after.
pub fn icon_pixels(icon: HICON, max: u32) -> Option<(u32, u32, Vec<u8>)> {
    let f = wic()?;
    unsafe {
        let bmp = f.CreateBitmapFromHICON(icon).ok()?;
        wic_pixels(&f, &bmp.cast().ok()?, max)
    }
}

/// Dominant, slightly saturated color of an image, for tinting UI.
pub fn accent(px: &[u8]) -> [f32; 3] {
    let (mut r, mut g, mut b, mut wsum) = (0f32, 0f32, 0f32, 0f32);
    for p in px.as_chunks::<4>().0.iter().step_by(7) {
        let (pb, pg, pr) = (p[0] as f32, p[1] as f32, p[2] as f32);
        let mx = pr.max(pg).max(pb);
        let mn = pr.min(pg).min(pb);
        let w = (mx - mn) / 255.0 * (mx / 255.0) + 0.02; // favour vivid, bright pixels
        r += pr * w;
        g += pg * w;
        b += pb * w;
        wsum += w;
    }
    if wsum <= 0.0 {
        return [0.9, 0.9, 0.95];
    }
    let mut c = [r / wsum / 255.0, g / wsum / 255.0, b / wsum / 255.0];
    let mx = c[0].max(c[1]).max(c[2]).max(0.001);
    let lift = (0.85 / mx).min(3.0); // normalise brightness so it reads on black
    for v in &mut c {
        *v = (*v * lift).min(1.0);
    }
    c
}

// ---------------- audio ----------------

#[implement(IAudioEndpointVolumeCallback)]
struct VolumeCb;

impl IAudioEndpointVolumeCallback_Impl for VolumeCb_Impl {
    fn OnNotify(&self, data: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> Result<()> {
        if let Some(d) = unsafe { data.as_ref() } {
            post_raw(WM_APP_VOLUME, (d.fMasterVolume * 1000.0).round() as usize, d.bMuted.as_bool() as isize);
        }
        Ok(())
    }
}

#[implement(IMMNotificationClient)]
struct DeviceCb;

impl IMMNotificationClient_Impl for DeviceCb_Impl {
    /// Earbuds connecting usually activate an endpoint without changing the
    /// default device (especially behind virtual drivers like Nahimic).
    fn OnDeviceStateChanged(&self, id: &PCWSTR, state: DEVICE_STATE) -> Result<()> {
        if state == DEVICE_STATE_ACTIVE {
            if let Ok(s) = unsafe { id.to_string() } {
                post(WM_APP_DEVICE_ON, s);
            }
        }
        Ok(())
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _: &PCWSTR) -> Result<()> {
        if flow == eRender && role == eConsole {
            post_raw(WM_APP_DEVICE, 0, 0);
        }
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> Result<()> {
        Ok(())
    }
}

pub struct Audio {
    devices: IMMDeviceEnumerator,
    endpoint: Option<IAudioEndpointVolume>,
    /// The output's peak meter (what's playing, as a level; no audio is captured).
    meter: Option<IAudioMeterInformation>,
    volume_cb: IAudioEndpointVolumeCallback,
    device_cb: IMMNotificationClient,
}

impl Audio {
    pub fn new() -> Option<Self> {
        unsafe {
            let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let device_cb: IMMNotificationClient = DeviceCb.into();
            let _ = devices.RegisterEndpointNotificationCallback(&device_cb);
            let mut a = Self { devices, endpoint: None, meter: None, volume_cb: VolumeCb.into(), device_cb };
            a.rebind();
            Some(a)
        }
    }

    /// (Re)attach to the default output. Returns its friendly name.
    pub fn rebind(&mut self) -> Option<String> {
        unsafe {
            if let Some(ep) = self.endpoint.take() {
                let _ = ep.UnregisterControlChangeNotify(&self.volume_cb);
            }
            let dev = self.devices.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
            if let Ok(ep) = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
                let _ = ep.RegisterControlChangeNotify(&self.volume_cb);
                self.endpoint = Some(ep);
            }
            self.meter = dev.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None).ok();
            let store = dev.OpenPropertyStore(STGM_READ).ok()?;
            let pv = store.GetValue(&PKEY_Device_FriendlyName).ok()?;
            let s = PropVariantToStringAlloc(&pv).ok()?;
            let name = s.to_string().ok();
            CoTaskMemFree(Some(s.0 as _));
            name
        }
    }

    /// Friendly name of an *output* endpoint (None for microphones, virtual
    /// audio drivers, or unknown ids).
    pub fn render_name(&self, id: &str) -> Option<String> {
        unsafe {
            let dev = self.devices.GetDevice(&HSTRING::from(id)).ok()?;
            if dev.cast::<IMMEndpoint>().ok()?.GetDataFlow().ok()? != eRender {
                return None;
            }
            let store = dev.OpenPropertyStore(STGM_READ).ok()?;
            let pv = store.GetValue(&PKEY_Device_FriendlyName).ok()?;
            let s = PropVariantToStringAlloc(&pv).ok()?;
            let name = s.to_string().ok();
            CoTaskMemFree(Some(s.0 as _));
            name.filter(|n| !is_virtual_audio(n))
        }
    }

    /// Peak level of the sound going to the speakers right now (0..1).
    pub fn peak(&self) -> f32 {
        self.meter.as_ref().and_then(|m| unsafe { m.GetPeakValue().ok() }).unwrap_or(0.0)
    }

    pub fn level(&self) -> (f32, bool) {
        let Some(ep) = &self.endpoint else { return (0.0, false) };
        unsafe { (ep.GetMasterVolumeLevelScalar().unwrap_or(0.0), ep.GetMute().map(|m| m.as_bool()).unwrap_or(false)) }
    }

    pub fn set_mute(&self, muted: bool) {
        if let Some(ep) = &self.endpoint {
            unsafe {
                let _ = ep.SetMute(muted, std::ptr::null());
            }
        }
    }

    pub fn set(&self, v: f32) {
        if let Some(ep) = &self.endpoint {
            unsafe {
                if ep.GetMute().map(|m| m.as_bool()).unwrap_or(false) {
                    let _ = ep.SetMute(false, std::ptr::null());
                }
                let _ = ep.SetMasterVolumeLevelScalar(v.clamp(0.0, 1.0), std::ptr::null());
            }
        }
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        unsafe {
            if let Some(ep) = &self.endpoint {
                let _ = ep.UnregisterControlChangeNotify(&self.volume_cb);
            }
            let _ = self.devices.UnregisterEndpointNotificationCallback(&self.device_cb);
        }
    }
}

/// Virtual/processing endpoints that aren't something the user plugged in.
pub fn is_virtual_audio(name: &str) -> bool {
    let l = name.to_lowercase();
    ["vad", "virtual", "voicemeeter", "cable", "steam streaming", "nahimic", "sonar"].iter().any(|k| l.contains(k))
}

// ---------------- power ----------------

pub const POWER_GUIDS: [GUID; 4] = [GUID_ACDC_POWER_SOURCE, GUID_BATTERY_PERCENTAGE_REMAINING, GUID_VIDEO_CURRENT_MONITOR_BRIGHTNESS, GUID_POWER_SAVING_STATUS];

/// Battery saver (Energy saver) is on: decorative motion pauses, function never does.
pub fn battery_saver() -> bool {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s).is_ok() && s.SystemStatusFlag == 1 }
}

pub fn register_power(hwnd: HWND) {
    for g in &POWER_GUIDS {
        unsafe {
            // Lives for the process; Windows cleans up on exit.
            let _ = RegisterPowerSettingNotification(HANDLE(hwnd.0), g, DEVICE_NOTIFY_WINDOW_HANDLE);
        }
    }
}

/// (has_battery, percent, on_ac)
pub fn battery() -> (bool, u8, bool) {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe {
        if GetSystemPowerStatus(&mut s).is_err() {
            return (false, 0, true);
        }
    }
    let has = s.BatteryFlag != 128 && s.BatteryFlag != 255 && s.BatteryLifePercent <= 100;
    (has, s.BatteryLifePercent.min(100), s.ACLineStatus == 1)
}

// ---------------- network ----------------

#[derive(Clone, PartialEq, Debug)]
pub struct Net {
    pub online: bool,
    pub wifi: bool,
    pub name: String,
}

fn net_state() -> Net {
    use windows::Networking::Connectivity::*;
    let Ok(p) = NetworkInformation::GetInternetConnectionProfile() else {
        return Net { online: false, wifi: false, name: String::new() };
    };
    let online = p.GetNetworkConnectivityLevel().map(|l| l == NetworkConnectivityLevel::InternetAccess).unwrap_or(false);
    let wifi = p.IsWlanConnectionProfile().unwrap_or(false);
    let name = if wifi {
        p.WlanConnectionProfileDetails().and_then(|d| d.GetConnectedSsid()).map(|s| s.to_string()).unwrap_or_default()
    } else {
        p.ProfileName().map(|s| s.to_string()).unwrap_or_default()
    };
    Net { online, wifi, name }
}

/// Free bytes on the drive holding `dir`.
pub fn free_space(dir: &std::path::Path) -> Option<u64> {
    let mut free = 0u64;
    let wide = windows::core::HSTRING::from(dir.as_os_str());
    unsafe { windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(&wide, Some(&mut free), None, None).ok()? };
    Some(free)
}

/// Watch the Screenshots folder (Win+PrtScn, Snipping Tool) and post each new image once it is
/// fully written. One thread, asleep in the kernel until the folder changes.
pub fn watch_screenshots() {
    use windows::Win32::UI::Shell::{FOLDERID_Screenshots, KNOWN_FOLDER_FLAG, SHGetKnownFolderPath};
    let dir = unsafe {
        let Ok(p) = SHGetKnownFolderPath(&FOLDERID_Screenshots, KNOWN_FOLDER_FLAG(0), None) else { return };
        let d = p.to_string().unwrap_or_default();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
        d
    };
    watch_folder(dir, WM_APP_SHOT, is_image, false);
}

/// Explorer's right-click → Send to → "Quick Share (Piko)": a shortcut to `piko.exe --send`
/// (Explorer appends the selected files). Toggles: returns whether it exists afterwards.
pub fn toggle_send_to() -> bool {
    use windows::core::{Interface, HSTRING};
    use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{FOLDERID_SendTo, IShellLinkW, SHGetKnownFolderPath, ShellLink, KNOWN_FOLDER_FLAG};
    let Some(lnk) = (unsafe {
        SHGetKnownFolderPath(&FOLDERID_SendTo, KNOWN_FOLDER_FLAG(0), None).ok().map(|p| {
            let d = p.to_string().unwrap_or_default();
            windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
            std::path::PathBuf::from(d).join(SEND_TO_LNK)
        })
    }) else {
        return false;
    };
    if lnk.exists() {
        let _ = std::fs::remove_file(&lnk);
        return lnk.exists();
    }
    let Ok(exe) = std::env::current_exe() else { return false };
    unsafe {
        let made = (|| -> windows::core::Result<()> {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&HSTRING::from(exe.as_os_str()))?;
            link.SetArguments(&HSTRING::from("--send"))?;
            link.SetDescription(&HSTRING::from("Send to an Android phone with Quick Share"))?;
            link.cast::<IPersistFile>()?.Save(&HSTRING::from(lnk.as_os_str()), true)
        })();
        made.is_ok() && lnk.exists()
    }
}

pub fn send_to_installed() -> bool {
    use windows::Win32::UI::Shell::{FOLDERID_SendTo, SHGetKnownFolderPath, KNOWN_FOLDER_FLAG};
    unsafe {
        SHGetKnownFolderPath(&FOLDERID_SendTo, KNOWN_FOLDER_FLAG(0), None).ok().is_some_and(|p| {
            let d = p.to_string().unwrap_or_default();
            windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
            std::path::Path::new(&d).join(SEND_TO_LNK).exists()
        })
    }
}

/// Post `msg` (Box<String>) for each file that appears in `dir`, once it's fully written.
/// `exclusive`: wait until nobody else has it open (files copied over the network grow slowly,
/// or arrive preallocated); otherwise until its size holds still. One thread, asleep in the
/// kernel until the folder changes.
pub fn watch_folder(dir: String, msg: u32, keep: fn(&str) -> bool, exclusive: bool) {
    use windows::Win32::Storage::FileSystem::{FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_SIZE};
    use windows::Win32::System::Threading::{WaitForSingleObject, INFINITE};
    std::thread::spawn(move || unsafe {
        if dir.is_empty() || std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        let wide = windows::core::HSTRING::from(dir.as_str());
        let Ok(h) = FindFirstChangeNotificationW(&wide, false, FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_SIZE) else { return };
        let newest = |since: std::time::SystemTime| -> Vec<(std::time::SystemTime, String)> {
            std::fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|e| {
                    let m = e.metadata().ok()?;
                    let t = m.created().or_else(|_| m.modified()).ok()?;
                    let p = e.path().to_string_lossy().into_owned();
                    (m.is_file() && t > since && keep(&p)).then_some((t, p))
                })
                .collect()
        };
        let mut since = std::time::SystemTime::now();
        while WaitForSingleObject(h, INFINITE).0 == 0 {
            std::thread::sleep(std::time::Duration::from_millis(400)); // let the writer finish
            let mut found = newest(since);
            found.sort();
            for (t, path) in found {
                if exclusive {
                    // Up to 30 minutes for a big copy over Wi-Fi: the writer's handle closes at the end.
                    use std::os::windows::fs::OpenOptionsExt;
                    let free = || std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).is_ok();
                    let mut tries = 0;
                    while !free() && tries < 3600 {
                        std::thread::sleep(std::time::Duration::from_millis(500));
                        tries += 1;
                    }
                    if !std::path::Path::new(&path).is_file() {
                        continue; // cancelled and deleted
                    }
                } else {
                    // Written completely? Same size twice in a row.
                    let size = || std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    let mut last = size();
                    for _ in 0..20 {
                        std::thread::sleep(std::time::Duration::from_millis(150));
                        let now = size();
                        if now == last && now > 0 {
                            break;
                        }
                        last = now;
                    }
                }
                since = since.max(t);
                post(msg, path);
            }
            if FindNextChangeNotification(h).is_err() {
                break;
            }
        }
        let _ = FindCloseChangeNotification(h);
    });
}

/// Explorer's "TaskbarCreated" message (it restarted: add the tray icon again).
pub fn taskbar_created() -> u32 {
    static ID: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *ID.get_or_init(|| unsafe { RegisterWindowMessageW(windows::core::w!("TaskbarCreated")) })
}

/// Tell Explorer a file's icon changed, so the shell's icon cache (Explorer, Start, the dock's
/// app icons) reads it again instead of showing an older build's.
pub fn refresh_shell_icon(path: &std::path::Path) {
    let p = HSTRING::from(path.as_os_str());
    unsafe { SHChangeNotify(SHCNE_UPDATEITEM, SHCNF_PATHW | SHCNF_FLUSHNOWAIT, Some(p.as_ptr() as _), None) };
}

/// The icon embedded in the executable, shared by Explorer and our windows.
pub fn app_icon() -> Option<HICON> {
    unsafe {
        let inst = GetModuleHandleW(None).ok()?;
        LoadIconW(Some(inst.into()), PCWSTR::from_raw(std::ptr::dangling::<u16>())).ok()
    }
}

/// Piko's notification-area icon: the one-colour mark, black on a light taskbar and white on a
/// dark one (resources 2 and 3), at the small-icon size for the current DPI.
pub fn set_tray_icon(hwnd: HWND, on: bool) {
    use windows::Win32::UI::Shell::*;
    unsafe {
        let mut nid = NOTIFYICONDATAW { cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: 1, ..Default::default() };
        if !on {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            return;
        }
        let id = if crate::quick::taskbar_light() { 2 } else { 3 };
        let Ok(inst) = GetModuleHandleW(None) else { return };
        let Ok(icon) = windows::Win32::UI::Controls::LoadIconMetric(Some(inst.into()), PCWSTR::from_raw(id as *const u16), windows::Win32::UI::Controls::LIM_SMALL) else { return };
        nid.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE;
        nid.uCallbackMessage = WM_APP_TRAYICON;
        nid.hIcon = icon;
        for (d, c) in nid.szTip.iter_mut().zip(crate::APP_NAME.encode_utf16()) {
            *d = c;
        }
        if !Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool() {
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
        }
        // The shell keeps its own copy.
        let _ = DestroyIcon(icon);
    }
}

pub fn watch_network() {
    std::thread::spawn(|| {
        com_mta();
        post(WM_APP_NET, net_state());
        let handler = windows::Networking::Connectivity::NetworkStatusChangedEventHandler::new(|_| {
            post(WM_APP_NET, net_state());
            Ok(())
        });
        // Registration lives for the process.
        let _ = windows::Networking::Connectivity::NetworkInformation::NetworkStatusChanged(&handler);
    });
}

// ---------------- keyboard ----------------

static CAPS_DOWN: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn kb_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = unsafe { &*(lp.0 as *const KBDLLHOOKSTRUCT) };
        let up = matches!(wp.0 as u32, WM_KEYUP | WM_SYSKEYUP);
        match VIRTUAL_KEY(k.vkCode as u16) {
            VK_CAPITAL if !up => {
                if !CAPS_DOWN.swap(true, Ordering::Relaxed) {
                    post_raw(WM_APP_CAPS, 0, 0);
                }
            }
            VK_CAPITAL => CAPS_DOWN.store(false, Ordering::Relaxed),
            VK_SPACE | VK_SHIFT | VK_LSHIFT | VK_RSHIFT | VK_MENU | VK_LMENU | VK_RMENU | VK_LWIN | VK_RWIN | VK_CONTROL | VK_LCONTROL | VK_RCONTROL if up => {
                post_raw(WM_APP_LANG, 0, 0)
            }
            _ => {}
        }
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

/// Low-level hook only forwards Caps Lock and language-switch chords; no key data is kept.
///
/// It lives on a thread of its own that does nothing else: Windows holds every keystroke of
/// every app until the hook's thread has run it, so on the UI thread (busy drawing the dock, a
/// panel, a fade) typing anywhere would lag behind Piko.
pub fn hook_keyboard() {
    let _ = std::thread::Builder::new().name("piko-keys".into()).spawn(|| unsafe {
        let module = GetModuleHandleW(None).ok().map(|m| HINSTANCE(m.0));
        let Ok(hook) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(kb_proc), module, 0) else { return };
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {}
        let _ = UnhookWindowsHookEx(hook);
    });
}

pub fn caps_on() -> bool {
    unsafe { GetKeyState(VK_CAPITAL.0 as i32) & 1 == 1 }
}

/// How many keyboard layouts the user has (the menu bar shows the current one only if > 1).
pub fn layout_count() -> usize {
    unsafe { GetKeyboardLayoutList(None) }.max(0) as usize
}

pub fn fg_layout() -> isize {
    unsafe {
        let fg = GetForegroundWindow();
        let tid = GetWindowThreadProcessId(fg, None);
        GetKeyboardLayout(tid).0 as isize
    }
}

/// Switches the app in front to the next keyboard layout at once (Win+Space's flyout is slow
/// and takes a second press). Returns the new layout, None if there is no other one.
pub fn next_layout() -> Option<isize> {
    unsafe {
        let mut list = [HKL::default(); 32];
        let n = GetKeyboardLayoutList(Some(&mut list)).clamp(0, 32) as usize;
        let list = &list[..n];
        let fg = GetForegroundWindow();
        if list.len() < 2 || fg.is_invalid() {
            return None;
        }
        let now = fg_layout();
        let next = list[list.iter().position(|h| h.0 as isize == now).map_or(0, |i| (i + 1) % list.len())];
        // The focused control of the app in front takes the request (its window passes it on).
        let mut gui = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        let tid = GetWindowThreadProcessId(fg, None);
        let target = if GetGUIThreadInfo(tid, &mut gui).is_ok() && !gui.hwndFocus.is_invalid() { gui.hwndFocus } else { fg };
        PostMessageW(Some(target), WM_INPUTLANGCHANGEREQUEST, WPARAM(0), LPARAM(next.0 as isize)).ok()?;
        Some(next.0 as isize)
    }
}

/// (native language name, short code) for a keyboard layout handle.
pub fn layout_name(hkl: isize) -> (String, String) {
    let lcid = (hkl & 0xffff) as u32;
    let mut buf = [0u16; 85];
    let n = unsafe { LCIDToLocaleName(lcid, Some(&mut buf), 0) };
    if n <= 1 {
        return ("Keyboard".into(), "??".into());
    }
    let tag = String::from_utf16_lossy(&buf[..n as usize - 1]);
    let code = tag.split('-').next().unwrap_or("").to_uppercase();
    let mut out = [0u16; 128];
    let m = unsafe { GetLocaleInfoEx(PCWSTR(buf.as_ptr()), LOCALE_SNATIVELANGUAGENAME, Some(&mut out)) };
    let mut name = if m > 1 { String::from_utf16_lossy(&out[..m as usize - 1]) } else { tag };
    if let Some(first) = name.chars().next() {
        name = first.to_uppercase().collect::<String>() + &name[first.len_utf8()..];
    }
    (name, code)
}

// ---------------- foreground / full-screen ----------------

pub static FG_PENDING: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn win_event(_: HWINEVENTHOOK, event: u32, hwnd: HWND, id_object: i32, _: i32, _: u32, _: u32) {
    let _ = (event, hwnd, id_object);
    // Coalesce bursts of foreground switches (Alt+Tab).
    if !FG_PENDING.swap(true, Ordering::Relaxed) {
        post_raw(WM_APP_FG, 1, 0);
    }
}

pub fn hook_foreground() {
    unsafe {
        SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(win_event), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
    }
}

/// Is the foreground window an app (not the desktop or taskbar) on `mon`? Only then can it go
/// full-screen in place (browser video, F11), so only then does Piko keep checking.
pub fn app_in_front_on(mon: HMONITOR, me: HWND) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() || fg == me || MonitorFromWindow(fg, MONITOR_DEFAULTTONULL) != mon {
            return false;
        }
        let mut cls = [0u16; 64];
        let n = GetClassNameW(fg, &mut cls) as usize;
        !matches!(String::from_utf16_lossy(&cls[..n]).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
    }
}

/// Is `fg` an app window maximized on `mon` (or filling its work area, like a snapped-full
/// window)? The desktop, the taskbar and our own windows never count.
pub fn maximized_on(mon: HMONITOR, fg: HWND, me: HWND) -> bool {
    unsafe {
        if fg.is_invalid() || fg == me || IsIconic(fg).as_bool() || !crate::dock::apps::is_app_window(fg) || MonitorFromWindow(fg, MONITOR_DEFAULTTONULL) != mon {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == std::process::id() {
            return false;
        }
        if IsZoomed(fg).as_bool() {
            return true;
        }
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let mut wr = RECT::default();
        if !GetMonitorInfoW(mon, &mut mi).as_bool() || GetWindowRect(fg, &mut wr).is_err() {
            return false;
        }
        let w = mi.rcWork;
        // Within a few pixels of the work area on every side (invisible resize borders included).
        wr.left <= w.left + 8 && wr.top <= w.top + 8 && wr.right >= w.right - 8 && wr.bottom >= w.bottom - 8
    }
}

/// The foreground app window's visible frame (no invisible resize borders) meets `area` (screen
/// pixels) on display `mon`: the dock's "hide when covered".
pub fn covers(mon: HMONITOR, fg: HWND, me: HWND, area: RECT) -> bool {
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
    unsafe {
        if fg.is_invalid() || fg == me || IsIconic(fg).as_bool() || !IsWindowVisible(fg).as_bool() || !crate::dock::apps::is_app_window(fg) || MonitorFromWindow(fg, MONITOR_DEFAULTTONULL) != mon {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == std::process::id() {
            return false;
        }
        let mut r = RECT::default();
        if DwmGetWindowAttribute(fg, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut RECT as *mut _, std::mem::size_of::<RECT>() as u32).is_err() && GetWindowRect(fg, &mut r).is_err() {
            return false;
        }
        overlaps(r, area)
    }
}

/// Two rectangles share some area (touching edges don't count).
pub fn overlaps(a: RECT, b: RECT) -> bool {
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}

/// The foreground window is an app in full screen on `mon`.
pub fn fullscreen_on(mon: HMONITOR, me: HWND) -> bool {
    let fg = unsafe { GetForegroundWindow() };
    fg != me && window_fullscreen_on(fg, mon)
}

/// Window `fg` (the one in front on `mon`) is an app in full screen there.
pub fn window_fullscreen_on(fg: HWND, mon: HMONITOR) -> bool {
    unsafe {
        if fg.is_invalid() || MonitorFromWindow(fg, MONITOR_DEFAULTTONULL) != mon {
            return false;
        }
        // Piko's own (the dock's close-fade copy is activated, the size of the display, as the
        // last window closes): never an app in full screen.
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == std::process::id() {
            return false;
        }
        let mut cls = [0u16; 64];
        let n = GetClassNameW(fg, &mut cls) as usize;
        let cls = String::from_utf16_lossy(&cls[..n]);
        if matches!(cls.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "XamlExplorerHostIslandWindow" | "Windows.UI.Core.CoreWindow") {
            return false;
        }
        // A game's own full screen, or presentation mode. Windows' answer is for the whole session
        // and can outlast the game (minimized, on another display): it counts only for this
        // display's app in front, and only while it has the focus.
        if let (true, Ok(s)) = (fg == GetForegroundWindow(), SHQueryUserNotificationState()) {
            if s == QUNS_RUNNING_D3D_FULL_SCREEN || s == QUNS_PRESENTATION_MODE {
                return !IsIconic(fg).as_bool();
            }
        }
        // Maximized is not full screen, even drawing its own title bar (Terminal, browsers) on a
        // display with no taskbar, where it covers all of it. Full screen drops the resizing frame
        // (a browser's F11, Terminal's, a game), maximized or not.
        let style = GetWindowLongW(fg, GWL_STYLE) as u32;
        if IsZoomed(fg).as_bool() && style & WS_THICKFRAME.0 != 0 {
            return false;
        }
        if style & WS_CAPTION.0 == WS_CAPTION.0 {
            return false; // a maximised window with a title bar is not "full-screen"
        }
        let mut wr = RECT::default();
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetWindowRect(fg, &mut wr).is_err() || !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return false;
        }
        let m = mi.rcMonitor;
        wr.left <= m.left && wr.top <= m.top && wr.right >= m.right && wr.bottom >= m.bottom
    }
}

/// Presses the Windows key with `vk` (alone when `None`), as if typed: Win+Tab, Win+D, Start…
pub fn win_chord(vk: Option<VIRTUAL_KEY>) {
    let key = |vk: VIRTUAL_KEY, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) }, ..Default::default() } },
    };
    let mut keys = vec![key(VK_LWIN, false)];
    if let Some(v) = vk {
        keys.extend([key(v, false), key(v, true)]);
    }
    keys.push(key(VK_LWIN, true));
    unsafe {
        SendInput(&keys, std::mem::size_of::<INPUT>() as i32);
    }
}

// ---------------- clipboard ----------------

struct ClipGuard;
impl Drop for ClipGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

fn open_clipboard(hwnd: HWND) -> Option<ClipGuard> {
    // Another app may hold it briefly; a few quick retries beat a timer.
    for _ in 0..4 {
        if unsafe { OpenClipboard(Some(hwnd)) }.is_ok() {
            return Some(ClipGuard);
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    None
}

fn fmt(name: PCWSTR) -> u32 {
    unsafe { RegisterClipboardFormatW(name) }
}

/// Clipboard text, unless the source marked it private (password managers).
pub fn read_clipboard(hwnd: HWND) -> Option<String> {
    unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_err() {
            return None;
        }
        let _g = open_clipboard(hwnd)?;
        if IsClipboardFormatAvailable(fmt(windows::core::w!("ExcludeClipboardContentFromMonitorProcessing"))).is_ok() {
            return None;
        }
        let allow = fmt(windows::core::w!("CanIncludeInClipboardHistory"));
        if let Ok(h) = GetClipboardData(allow) {
            let p = GlobalLock(HGLOBAL(h.0)) as *const u32;
            let deny = !p.is_null() && *p == 0;
            let _ = GlobalUnlock(HGLOBAL(h.0));
            if deny {
                return None;
            }
        }
        let h = GetClipboardData(CF_UNICODETEXT.0 as u32).ok()?;
        let g = HGLOBAL(h.0);
        let p = GlobalLock(g) as *const u16;
        if p.is_null() {
            return None;
        }
        let max = GlobalSize(g) / 2;
        let mut len = 0;
        while len < max && *p.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
        let _ = GlobalUnlock(g);
        Some(s)
    }
}

pub fn write_clipboard(hwnd: HWND, s: &str) -> bool {
    unsafe {
        let Some(_g) = open_clipboard(hwnd) else { return false };
        let _ = EmptyClipboard();
        let wide: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
        let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) else { return false };
        let p = GlobalLock(mem) as *mut u16;
        if p.is_null() {
            let _ = GlobalFree(Some(mem));
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
        let _ = GlobalUnlock(mem);
        if SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(mem.0))).is_err() {
            let _ = GlobalFree(Some(mem));
            return false;
        }
        true
    }
}

// ---------------- drag & drop ----------------

fn hdrop_format() -> FORMATETC {
    FORMATETC { cfFormat: CF_HDROP.0, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 }
}

fn has_files(d: &IDataObject) -> bool {
    unsafe { d.QueryGetData(&hdrop_format()) == S_OK }
}

fn read_files(d: &IDataObject) -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let Ok(mut medium) = d.GetData(&hdrop_format()) else { return out };
        let hdrop = HDROP(medium.u.hGlobal.0);
        let n = DragQueryFileW(hdrop, u32::MAX, None);
        for i in 0..n {
            let len = DragQueryFileW(hdrop, i, None) as usize;
            let mut buf = vec![0u16; len + 1];
            DragQueryFileW(hdrop, i, Some(&mut buf));
            out.push(String::from_utf16_lossy(&buf[..len]));
        }
        ReleaseStgMedium(&mut medium);
    }
    out
}

/// Files, or shell items without a file (an app dragged from Start).
/// The effect a drop on the dock shows, among those the source allows: a copy, else a link (Start
/// lets its apps be linked only). Never a move: the source would delete what it sent.
fn allowed(offered: DROPEFFECT) -> DROPEFFECT {
    [DROPEFFECT_COPY, DROPEFFECT_LINK].into_iter().find(|e| offered.0 & e.0 != 0).unwrap_or(DROPEFFECT_NONE)
}

fn has_items(d: &IDataObject) -> bool {
    let idlist = FORMATETC { cfFormat: unsafe { RegisterClipboardFormatW(windows::core::w!("Shell IDList Array")) } as u16, ..hdrop_format() };
    has_files(d) || unsafe { d.QueryGetData(&idlist) } == S_OK
}

/// File paths; for items that aren't files, the shell's parsing name (Start's apps:
/// `::{4234D49B-…}\<AppUserModelID>`).
fn read_items(d: &IDataObject) -> Vec<String> {
    let files = read_files(d);
    if !files.is_empty() {
        return files;
    }
    let mut out = Vec::new();
    unsafe {
        let Ok(arr) = SHCreateShellItemArrayFromDataObject::<_, IShellItemArray>(d) else { return out };
        for i in 0..arr.GetCount().unwrap_or(0) {
            let Ok(item) = arr.GetItemAt(i) else { continue };
            let name = item.GetDisplayName(SIGDN_FILESYSPATH).or_else(|_| item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING));
            if let Ok(p) = name {
                out.push(p.to_string().unwrap_or_default());
                windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
            }
        }
    }
    out.retain(|s| !s.is_empty());
    out
}

#[implement(IDropTarget)]
struct DropTarget;

impl IDropTarget_Impl for DropTarget_Impl {
    fn DragEnter(&self, data: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let ok = data.as_ref().map(has_files).unwrap_or(false);
        ACCEPT.store(ok, Ordering::Relaxed);
        DRAG_AT.store(-1, Ordering::Relaxed);
        unsafe { *effect = if ok { DROPEFFECT_COPY } else { DROPEFFECT_NONE } };
        if ok {
            post_raw(WM_APP_DRAG, 1, 0);
            drag_at(pt);
        }
        Ok(())
    }
    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let ok = ACCEPT.load(Ordering::Relaxed);
        unsafe { *effect = if ok { DROPEFFECT_COPY } else { DROPEFFECT_NONE } };
        if ok {
            drag_at(pt);
        }
        Ok(())
    }
    fn DragLeave(&self) -> Result<()> {
        post_raw(WM_APP_DRAG, 0, 0);
        Ok(())
    }
    fn Drop(&self, data: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, _: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let files = data.as_ref().map(read_files).unwrap_or_default();
        unsafe { *effect = if files.is_empty() { DROPEFFECT_NONE } else { DROPEFFECT_COPY } };
        if !files.is_empty() {
            post(WM_APP_DROP, files);
        }
        post_raw(WM_APP_DRAG, 0, 0);
        Ok(())
    }
}

static ACCEPT: AtomicBool = AtomicBool::new(false);
static DRAG_AT: AtomicIsize = AtomicIsize::new(-1);

/// Where a file drag is over the notch, as WM_APP_DRAG wp = 2 with mouse-message lParam
/// (client pixels); posted only when it moves (DragOver fires continuously).
fn drag_at(pt: &POINTL) {
    let mut p = POINT { x: pt.x, y: pt.y };
    unsafe {
        let _ = ScreenToClient(hwnd(), &mut p);
    }
    let lp = ((p.y as u16 as isize) << 16) | p.x as u16 as isize;
    if DRAG_AT.swap(lp, Ordering::Relaxed) != lp {
        post_raw(WM_APP_DRAG, 2, lp);
    }
}

pub fn register_drop(hwnd: HWND) {
    let t: IDropTarget = DropTarget.into();
    unsafe {
        let _ = RegisterDragDrop(hwnd, &t);
    }
}

/// A drop target for another window (the dock). Dropped files arrive as `msg` with
/// Box<(Vec<String>, x, y)> (screen pixels); while a file drag hovers, `msg + 1` reports where
/// (wp 1, lp = screen x | y << 16, only when it moves) and wp 0 when it leaves.
#[implement(IDropTarget)]
struct FilesTo {
    hwnd: isize,
    msg: u32,
    accept: std::cell::Cell<bool>,
    last: std::cell::Cell<isize>,
}

impl FilesTo_Impl {
    fn hover(&self, pt: Option<&POINTL>) {
        let h = HWND(self.hwnd as *mut _);
        let (wp, lp) = match pt {
            Some(p) => (1, ((p.y as u16 as isize) << 16) | p.x as u16 as isize),
            None => (0, -1),
        };
        if self.last.replace(lp) != lp || wp == 0 {
            unsafe {
                let _ = PostMessageW(Some(h), self.msg + 1, WPARAM(wp), LPARAM(lp));
            }
        }
    }
}

impl IDropTarget_Impl for FilesTo_Impl {
    fn DragEnter(&self, data: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let ok = data.as_ref().map(has_items).unwrap_or(false);
        self.accept.set(ok);
        self.last.set(-2);
        unsafe { *effect = if ok { allowed(*effect) } else { DROPEFFECT_NONE } };
        if ok {
            self.hover(Some(pt));
        }
        Ok(())
    }
    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let ok = self.accept.get();
        unsafe { *effect = if ok { allowed(*effect) } else { DROPEFFECT_NONE } };
        if ok {
            self.hover(Some(pt));
        }
        Ok(())
    }
    fn DragLeave(&self) -> Result<()> {
        self.hover(None);
        Ok(())
    }
    fn Drop(&self, data: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let files = data.as_ref().map(read_items).unwrap_or_default();
        unsafe { *effect = if files.is_empty() { DROPEFFECT_NONE } else { allowed(*effect) } };
        if !files.is_empty() {
            let p = Box::into_raw(Box::new((files, pt.x, pt.y)));
            unsafe {
                if PostMessageW(Some(HWND(self.hwnd as *mut _)), self.msg, WPARAM(0), LPARAM(p as isize)).is_err() {
                    drop(Box::from_raw(p));
                }
            }
        }
        self.hover(None);
        Ok(())
    }
}

pub fn register_drop_to(hwnd: HWND, msg: u32) {
    let t: IDropTarget = FilesTo { hwnd: hwnd.0 as isize, msg, accept: Default::default(), last: Default::default() }.into();
    unsafe {
        let _ = RegisterDragDrop(hwnd, &t);
    }
}

/// Shell data object for a file (CF_HDROP + shell formats); what Explorer would drag.
pub fn file_data(path: &str) -> Option<IDataObject> {
    unsafe {
        let item = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(path), None).ok()?;
        item.BindToHandler::<_, IDataObject>(None, &BHID_DataObject).ok()
    }
}

/// Data object carrying plain text (CF_UNICODETEXT).
pub fn text_data(s: &str) -> Option<IDataObject> {
    unsafe {
        let data = SHCreateDataObject::<_, IDataObject>(None, None, None::<&IDataObject>).ok()?;
        let wide: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
        let mem = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2).ok()?;
        let p = GlobalLock(mem) as *mut u16;
        if p.is_null() {
            let _ = GlobalFree(Some(mem));
            return None;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
        let _ = GlobalUnlock(mem);
        let fmt = FORMATETC { cfFormat: CF_UNICODETEXT.0, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
        let medium = STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u: STGMEDIUM_0 { hGlobal: mem }, pUnkForRelease: std::mem::ManuallyDrop::new(None) };
        // fRelease = true: the data object now owns `mem`.
        if data.SetData(&fmt, &medium, true).is_err() {
            let _ = GlobalFree(Some(mem));
            return None;
        }
        Some(data)
    }
}

/// Modal shell drag of a file (shell supplies drag image + drop source).
/// Must be called while the app state is NOT borrowed (runs a nested loop).
pub fn drag_out(hwnd: HWND, path: &str) {
    if let Some(data) = file_data(path) {
        unsafe {
            let _ = SHDoDragDrop(Some(hwnd), &data, None, DROPEFFECT_COPY | DROPEFFECT_LINK);
        }
    }
}

/// Modal drag of plain text (clipboard history item → chat, email, editor).
pub fn drag_text(hwnd: HWND, s: &str) {
    if let Some(data) = text_data(s) {
        unsafe {
            let _ = SHDoDragDrop(Some(hwnd), &data, None, DROPEFFECT_COPY);
        }
    }
}

pub fn open_path(path: &str) {
    unsafe {
        ShellExecuteW(None, windows::core::w!("open"), &HSTRING::from(path), None, None, SW_SHOWNORMAL);
    }
}

// ---------------- misc ----------------

const RUN_KEY: PCWSTR = windows::core::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE: PCWSTR = windows::core::w!("Piko");
const SEND_TO_LNK: &str = "Quick Share (Piko).lnk";

/// The main window of a build from before a rename, if one is running (it has its own window
/// class and single-instance mutex, so it would otherwise run side by side with this one).
pub fn legacy_window() -> Option<HWND> {
    crate::LEGACY_NAMES.iter().find_map(|n| {
        let class = windows::core::HSTRING::from(format!("{n}Notch"));
        unsafe { FindWindowW(PCWSTR(class.as_ptr()), None) }.ok().filter(|h| !h.is_invalid())
    })
}

fn close_legacy_build() {
    if let Some(h) = legacy_window() {
        unsafe {
            let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

/// One-time move from the app's former names ([`crate::LEGACY_NAMES`]): the start-with-Windows
/// entry and the Send to shortcut are recreated for this exe; the data folder moves in
/// `store::data_dir`.
pub fn migrate_legacy_name() {
    close_legacy_build();
    for name in crate::LEGACY_NAMES {
        let old_name = windows::core::HSTRING::from(name);
        let old_run = windows::core::PCWSTR(old_name.as_ptr());
        unsafe {
            if RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, old_run, RRF_RT_REG_SZ, None, None, None) == ERROR_SUCCESS {
                let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, old_run);
                set_autostart(true);
            }
        }
    }
    use windows::Win32::UI::Shell::{FOLDERID_SendTo, SHGetKnownFolderPath, KNOWN_FOLDER_FLAG};
    let Some(send_to) = (unsafe {
        SHGetKnownFolderPath(&FOLDERID_SendTo, KNOWN_FOLDER_FLAG(0), None).ok().map(|p| {
            let d = p.to_string().unwrap_or_default();
            windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
            std::path::PathBuf::from(d)
        })
    }) else {
        return;
    };
    let mut moved = false;
    for name in crate::LEGACY_NAMES {
        let old = send_to.join(format!("Quick Share ({name}).lnk"));
        moved |= old.exists() && std::fs::remove_file(&old).is_ok();
    }
    if moved && !send_to_installed() {
        toggle_send_to();
    }
}

pub fn autostart() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE, RRF_RT_REG_SZ, None, None, None) == ERROR_SUCCESS }
}

pub fn set_autostart(on: bool) {
    let exe = std::env::current_exe().ok();
    set_autostart_exe(exe.as_deref().filter(|_| on));
}

/// Start `exe` with Windows (None: don't).
pub fn set_autostart_exe(exe: Option<&std::path::Path>) {
    unsafe {
        if let Some(exe) = exe {
            let v: Vec<u16> = format!("\"{}\"", exe.display()).encode_utf16().chain(std::iter::once(0)).collect();
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE, REG_SZ.0, Some(v.as_ptr().cast()), (v.len() * 2) as u32);
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE);
        }
    }
}

pub fn animations_enabled() -> bool {
    let mut on = BOOL(1);
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    }
    on.as_bool()
}

/// Windows high contrast theme is on (Settings → Accessibility → Contrast themes).
pub fn high_contrast() -> bool {
    let mut hc = HIGHCONTRASTW { cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32, ..Default::default() };
    unsafe {
        SystemParametersInfoW(SPI_GETHIGHCONTRAST, hc.cbSize, Some(&mut hc as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).is_ok() && hc.dwFlags.contains(HCF_HIGHCONTRASTON)
    }
}

/// Windows "Transparency effects" (Settings → Personalization → Colors). Off = opaque surfaces.
pub fn transparency_enabled() -> bool {
    let mut v = 1u32;
    let mut size = 4u32;
    unsafe {
        let r = RegGetValueW(
            HKEY_CURRENT_USER,
            windows::core::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            windows::core::w!("EnableTransparency"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut v as *mut _ as *mut _),
            Some(&mut size),
        );
        r != ERROR_SUCCESS || v != 0
    }
}

// ---------------- displays ----------------

/// Monitors with the primary first, then Windows' enumeration order.
pub fn monitors() -> Vec<HMONITOR> {
    unsafe extern "system" fn cb(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        unsafe { (*(lp.0 as *mut Vec<HMONITOR>)).push(m) };
        BOOL(1)
    }
    let mut v: Vec<HMONITOR> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut v as *mut _ as isize));
    }
    v.sort_by_key(|m| {
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        unsafe {
            let _ = GetMonitorInfoW(*m, &mut mi);
        }
        (mi.dwFlags & MONITORINFOF_PRIMARY) == 0
    });
    v
}

// ---------------- camera / microphone in use ----------------

#[derive(Default, Clone, PartialEq, Debug)]
pub struct Privacy {
    pub cam: Option<String>,
    pub mic: Option<String>,
}

const CONSENT: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\";

fn qword(key: HKEY, sub: &str, name: PCWSTR) -> u64 {
    let sub = HSTRING::from(sub);
    let mut v = 0u64;
    let mut n = 8u32;
    unsafe {
        let _ = RegGetValueW(key, PCWSTR(sub.as_ptr()), name, RRF_RT_REG_QWORD, None, Some(&mut v as *mut _ as *mut _), Some(&mut n));
    }
    v
}

fn subkeys(key: HKEY) -> Vec<String> {
    let mut out = Vec::new();
    let mut buf = [0u16; 512];
    for i in 0.. {
        let mut len = buf.len() as u32;
        if unsafe { RegEnumKeyExW(key, i, Some(windows::core::PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None) } != ERROR_SUCCESS {
            break;
        }
        out.push(String::from_utf16_lossy(&buf[..len as usize]));
    }
    out
}

/// Friendly app name from a consent-store key ("C:#Program Files#Zoom#Zoom.exe",
/// "Microsoft.WindowsCamera_8wekyb3d8bbwe").
pub fn consent_app_name(k: &str) -> String {
    let last = k.rsplit('#').next().unwrap_or(k);
    let stem = last.trim_end_matches(".exe").trim_end_matches(".EXE");
    let stem = stem.split('_').next().unwrap_or(stem);
    stem.rsplit('.').next().unwrap_or(stem).to_string()
}

fn using(key: HKEY, name: &str) -> bool {
    qword(key, name, windows::core::w!("LastUsedTimeStop")) == 0 && qword(key, name, windows::core::w!("LastUsedTimeStart")) != 0
}

fn in_use(root: HKEY) -> Option<String> {
    for name in subkeys(root) {
        if name == "NonPackaged" {
            let mut np = HKEY::default();
            let sub = HSTRING::from("NonPackaged");
            if unsafe { RegOpenKeyExW(root, PCWSTR(sub.as_ptr()), None, KEY_READ, &mut np) } == ERROR_SUCCESS {
                let hit = subkeys(np).into_iter().find(|n| using(np, n));
                unsafe {
                    let _ = RegCloseKey(np);
                }
                if let Some(h) = hit {
                    return Some(consent_app_name(&h));
                }
            }
        } else if using(root, &name) {
            return Some(consent_app_name(&name));
        }
    }
    None
}

/// Sleeps on registry change notifications; wakes only when an app starts or
/// stops using the camera or microphone.
pub fn watch_privacy() {
    std::thread::spawn(|| unsafe {
        let mut keys = [HKEY::default(); 2];
        for (i, cap) in ["webcam", "microphone"].iter().enumerate() {
            let p = HSTRING::from(format!("{CONSENT}{cap}"));
            if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(p.as_ptr()), None, KEY_READ | KEY_NOTIFY, &mut keys[i]) != ERROR_SUCCESS {
                return;
            }
        }
        let events: Vec<HANDLE> = (0..2).filter_map(|_| windows::Win32::System::Threading::CreateEventW(None, false, false, None).ok()).collect();
        if events.len() != 2 {
            return;
        }
        let mut last = Privacy { cam: Some(String::new()), mic: None }; // force the first post
        loop {
            for (k, e) in keys.iter().zip(&events) {
                let _ = RegNotifyChangeKeyValue(*k, true, REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET, Some(*e), true);
            }
            let now = Privacy { cam: in_use(keys[0]), mic: in_use(keys[1]) };
            if now != last {
                post(WM_APP_PRIVACY, now.clone());
                last = now;
            }
            windows::Win32::System::Threading::WaitForMultipleObjects(&events, false, u32::MAX);
        }
    });
}

// ---------------- native volume / brightness flyout ----------------

fn native_osd_windows() -> Vec<HWND> {
    let mut found = Vec::new();
    unsafe {
        let Ok(tray) = FindWindowW(windows::core::w!("Shell_TrayWnd"), PCWSTR::null()) else { return found };
        let mut explorer = 0u32;
        GetWindowThreadProcessId(tray, Some(&mut explorer));
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let mut after: Option<HWND> = None;
        while let Ok(h) = FindWindowExW(None, after, windows::core::w!("XamlExplorerHostIslandWindow"), PCWSTR::null()) {
            after = Some(h);
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
            let mut r = RECT::default();
            let small = GetWindowRect(h, &mut r).is_ok() && (r.right - r.left) < sw / 2 && (r.bottom - r.top) < sh / 2;
            if pid == explorer && ex & WS_EX_NOACTIVATE.0 != 0 && small {
                found.push(h);
            }
        }
    }
    found
}

/// Make Explorer's volume/brightness flyout invisible and click-through (or
/// restore it). Same approach as Bloom; always restored on exit.
pub fn set_native_osd_hidden(hide: bool) {
    for h in native_osd_windows() {
        set_window_ghost(h, hide);
    }
}

/// Fully transparent + click-through (or back). Idempotent; a window that is
/// layered at alpha 0 is treated as ours to restore (even after a crash).
fn set_window_ghost(h: HWND, hide: bool) {
    unsafe {
        let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        let mut alpha = 255u8;
        let hidden = ex & WS_EX_LAYERED.0 != 0 && GetLayeredWindowAttributes(h, None, Some(&mut alpha), None).is_ok() && alpha == 0;
        if hide && !hidden {
            SetWindowLongW(h, GWL_EXSTYLE, (ex | WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0) as i32);
            let _ = SetLayeredWindowAttributes(h, COLORREF(0), 0, LWA_ALPHA);
        } else if !hide && hidden {
            let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
            SetWindowLongW(h, GWL_EXSTYLE, (ex & !(WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0)) as i32);
        }
    }
}

// ---------------- processes ----------------

/// Full program path of a process (None for protected/system processes).
pub fn pid_exe(pid: u32) -> Option<String> {
    use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut n).is_ok();
        let _ = CloseHandle(h);
        ok.then(|| String::from_utf16_lossy(&buf[..n as usize]))
    }
}

/// Program behind a window.
pub fn window_exe(h: HWND) -> Option<String> {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    (pid != 0).then(|| pid_exe(pid)).flatten()
}

/// Full paths of every process this user can see.
pub fn running_exes() -> Vec<String> {
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap, &mut e).is_ok();
        while more {
            if let Some(p) = pid_exe(e.th32ProcessID) {
                out.push(p);
            }
            more = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// When process `pid` started (100 ns ticks), if it can be asked.
fn started(pid: u32) -> Option<u64> {
    use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut c, mut e, mut k, mut u) = Default::default();
        let ok = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u).is_ok();
        let _ = CloseHandle(h);
        ok.then_some(((c.dwHighDateTime as u64) << 32) | c.dwLowDateTime as u64)
    }
}

/// Programs End task never touches: Windows itself, and the shell every app shares.
const PROTECTED: [&str; 9] = ["explorer.exe", "dwm.exe", "csrss.exe", "svchost.exe", "winlogon.exe", "services.exe", "lsass.exe", "wininit.exe", "applicationframehost.exe"];

/// Ends processes `pids` and everything they started (helpers, renderers, watchdogs that would
/// bring the app back), like Task Manager's End process tree. A child counts only if it started
/// after its parent, so a reused process id is never hit. What Windows refuses (an app running as
/// administrator) goes to one elevated `taskkill`, which asks first.
pub fn end_processes(pids: &[u32]) {
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE};
    let mut procs: Vec<(u32, u32, String)> = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap, &mut e).is_ok();
        while more {
            let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            procs.push((e.th32ProcessID, e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..n]).to_ascii_lowercase()));
            more = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    let me = std::process::id();
    let ok = |pid: u32| pid > 4 && pid != me && procs.iter().find(|p| p.0 == pid).is_some_and(|p| !PROTECTED.contains(&p.2.as_str()));
    let mut tree: Vec<u32> = pids.iter().copied().filter(|&p| ok(p)).collect();
    let mut i = 0;
    while i < tree.len() {
        let parent = tree[i];
        let born = started(parent);
        for &(pid, ppid, _) in &procs {
            if ppid == parent && ok(pid) && !tree.contains(&pid) && born.is_some_and(|b| started(pid).is_some_and(|c| c >= b)) {
                tree.push(pid);
            }
        }
        i += 1;
    }
    let refused: Vec<u32> = tree
        .into_iter()
        .filter(|&pid| unsafe {
            match OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid) {
                Ok(h) => {
                    // One that ended by itself meanwhile also refuses: it needs no elevation.
                    let ended = TerminateProcess(h, 1).is_ok() || WaitForSingleObject(h, 0) == WAIT_OBJECT_0;
                    let _ = CloseHandle(h);
                    !ended
                }
                Err(e) => e.code() == ERROR_ACCESS_DENIED.to_hresult(),
            }
        })
        .collect();
    if !refused.is_empty() {
        let args: String = refused.iter().map(|p| format!(" /PID {p}")).collect();
        let params = HSTRING::from(format!("/F /T{args}"));
        unsafe {
            let _ = windows::Win32::UI::Shell::ShellExecuteW(None, windows::core::w!("runas"), windows::core::w!("taskkill.exe"), &params, None, SW_HIDE);
        }
    }
}

// ---------------- files ----------------

/// Put files on the clipboard the way Explorer's Copy does (paste into chats, mail, folders).
pub fn copy_files(hwnd: HWND, paths: &[String]) -> bool {
    // DROPFILES header, then NUL-separated wide paths, then a final NUL.
    let mut wide: Vec<u16> = Vec::new();
    for p in paths {
        wide.extend(p.encode_utf16());
        wide.push(0);
    }
    wide.push(0);
    let head = std::mem::size_of::<DROPFILES>();
    unsafe {
        let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, head + wide.len() * 2) else { return false };
        let p = GlobalLock(mem) as *mut u8;
        if p.is_null() {
            let _ = GlobalFree(Some(mem));
            return false;
        }
        let df = p as *mut DROPFILES;
        (*df).pFiles = head as u32;
        (*df).fWide = BOOL(1);
        std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, p.add(head), wide.len() * 2);
        let _ = GlobalUnlock(mem);
        if OpenClipboard(Some(hwnd)).is_err() {
            let _ = GlobalFree(Some(mem));
            return false;
        }
        let _ = EmptyClipboard();
        let ok = SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(mem.0))).is_ok();
        let _ = CloseClipboard();
        if !ok {
            let _ = GlobalFree(Some(mem));
        }
        ok
    }
}

/// Move a file to the Recycle Bin (recoverable; no dialog).
pub fn recycle(path: &str) -> bool {
    let from: Vec<u16> = path.encode_utf16().chain([0, 0]).collect();
    let mut op = SHFILEOPSTRUCTW { wFunc: FO_DELETE, pFrom: PCWSTR(from.as_ptr()), fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT).0 as u16, ..Default::default() };
    unsafe { SHFileOperationW(&mut op) == 0 && !op.fAnyOperationsAborted.as_bool() }
}

/// Move (or copy) files into a folder the way Explorer does: undoable, with Windows' own
/// progress and name-conflict dialogs. Blocking: call from a worker thread.
pub fn move_files(files: &[String], to: &str, copy: bool) -> bool {
    let from: Vec<u16> = files.iter().flat_map(|f| f.encode_utf16().chain([0])).chain([0]).collect();
    let dest: Vec<u16> = to.encode_utf16().chain([0, 0]).collect();
    let mut op = SHFILEOPSTRUCTW { wFunc: if copy { FO_COPY } else { FO_MOVE }, pFrom: PCWSTR(from.as_ptr()), pTo: PCWSTR(dest.as_ptr()), fFlags: FOF_ALLOWUNDO.0 as u16, ..Default::default() };
    unsafe { SHFileOperationW(&mut op) == 0 && !op.fAnyOperationsAborted.as_bool() }
}

/// The Open dialog (multi-select). Modal: call only while the app isn't borrowed.
/// Posts WM_APP_PICKED with the chosen files (nothing if cancelled).
pub fn pick_files(owner: HWND) {
    unsafe {
        let Ok(d) = CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) else { return };
        let _ = d.SetOptions(FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM);
        let _ = d.SetTitle(&HSTRING::from("Choose files to send"));
        if d.Show(Some(owner)).is_err() {
            return;
        }
        let Ok(items) = d.GetResults() else { return };
        let mut out = Vec::new();
        for i in 0..items.GetCount().unwrap_or(0) {
            if let Ok(item) = items.GetItemAt(i) {
                if let Ok(p) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                    out.push(p.to_string().unwrap_or_default());
                    CoTaskMemFree(Some(p.0 as _));
                }
            }
        }
        if !out.is_empty() {
            post(WM_APP_PICKED, out);
        }
    }
}

// ---------------- per-app volume (Control center → Sound) ----------------

#[derive(Clone, Debug, PartialEq)]
pub struct MixerApp {
    pub pid: u32,
    pub name: String,
    pub volume: f32,
    pub muted: bool,
}

fn session_volumes() -> Vec<(u32, ISimpleAudioVolume)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(devices) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return out };
        let Ok(dev) = devices.GetDefaultAudioEndpoint(eRender, eConsole) else { return out };
        let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { return out };
        let Ok(list) = mgr.GetSessionEnumerator() else { return out };
        for i in 0..list.GetCount().unwrap_or(0) {
            let Ok(ctl) = list.GetSession(i) else { continue };
            let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else { continue };
            if ctl2.IsSystemSoundsSession() == S_OK || ctl.GetState().is_ok_and(|s| s == AudioSessionStateExpired) {
                continue;
            }
            let (Ok(pid), Ok(vol)) = (ctl2.GetProcessId(), ctl.cast::<ISimpleAudioVolume>()) else { continue };
            if pid != 0 {
                out.push((pid, vol));
            }
        }
    }
    out
}

/// Apps with an audio session on the default output, off the UI thread (WM_APP_MIXER).
pub fn read_mixer() {
    std::thread::spawn(|| {
        com_mta();
        let mut apps: Vec<MixerApp> = Vec::new();
        for (pid, vol) in session_volumes() {
            let name = pid_exe(pid).map(|p| crate::launcher::exe_name(&p)).unwrap_or_else(|| format!("App {pid}"));
            let (volume, muted) = unsafe { (vol.GetMasterVolume().unwrap_or(0.0), vol.GetMute().is_ok_and(|m| m.as_bool())) };
            match apps.iter_mut().find(|a| a.pid == pid) {
                Some(a) => a.volume = a.volume.max(volume),
                None => apps.push(MixerApp { pid, name, volume, muted }),
            }
        }
        apps.sort_by_cached_key(|a| a.name.to_lowercase());
        post(WM_APP_MIXER, apps);
    });
}

/// Set one app's volume (all of its sessions), or toggle its mute.
pub fn set_app_volume(pid: u32, volume: Option<f32>, mute: Option<bool>) {
    std::thread::spawn(move || {
        com_mta();
        for (p, vol) in session_volumes() {
            if p == pid {
                unsafe {
                    if let Some(v) = volume {
                        let _ = vol.SetMasterVolume(v.clamp(0.0, 1.0), std::ptr::null());
                    }
                    if let Some(m) = mute {
                        let _ = vol.SetMute(m, std::ptr::null());
                    }
                }
            }
        }
    });
}


// ---------------- time zones ----------------

pub struct Zone {
    pub key: String,
    pub display: String,
    info: windows::Win32::System::Time::DYNAMIC_TIME_ZONE_INFORMATION,
}

/// Every Windows time zone, in the order Windows lists them (west -> east).
pub fn zones() -> &'static [Zone] {
    use std::sync::OnceLock;
    use windows::Win32::System::Time::*;
    static Z: OnceLock<Vec<Zone>> = OnceLock::new();
    Z.get_or_init(|| {
        let mut v = Vec::new();
        for i in 0.. {
            let mut d = DYNAMIC_TIME_ZONE_INFORMATION::default();
            if unsafe { EnumDynamicTimeZoneInformation(i, &mut d) } != 0 {
                break;
            }
            let w = |a: &[u16]| String::from_utf16_lossy(&a[..a.iter().position(|c| *c == 0).unwrap_or(a.len())]);
            let key = w(&d.TimeZoneKeyName);
            let display = zone_display(&key).unwrap_or_else(|| key.clone());
            v.push(Zone { key, display, info: d });
        }
        v
    })
}

fn zone_display(key: &str) -> Option<String> {
    let sub = HSTRING::from(format!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Time Zones\\{key}"));
    let mut buf = [0u16; 256];
    let mut n = (buf.len() * 2) as u32;
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, PCWSTR(sub.as_ptr()), windows::core::w!("Display"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut n)) };
    (r == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&buf[..(n as usize / 2).saturating_sub(1)]))
}

/// Current UTC offset of a zone in minutes (DST-aware).
pub fn zone_offset_min(key: &str, utc_ms: i64) -> Option<i32> {
    use windows::Win32::System::Time::*;
    let z = zones().iter().find(|z| z.key == key)?;
    let ticks = (utc_ms + 11_644_473_600_000) * 10_000;
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        FileTimeToSystemTime(&ft, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTimeEx(Some(&z.info), &utc, &mut local).ok()?;
        let mut lf = FILETIME::default();
        SystemTimeToFileTime(&local, &mut lf).ok()?;
        let lt = ((lf.dwHighDateTime as i64) << 32) | lf.dwLowDateTime as i64;
        Some(((lt - ticks) / 600_000_000) as i32)
    }
}

/// "(UTC+09:00) Osaka, Sapporo, Tokyo" -> the city the query matched, else the first.
pub fn zone_city(display: &str, query: &str) -> String {
    let list = display.split_once(") ").map(|x| x.1).unwrap_or(display);
    let q = query.trim().to_lowercase();
    let cities: Vec<&str> = list.split(", ").map(|c| c.trim()).collect();
    cities.iter().find(|c| !q.is_empty() && c.to_lowercase().contains(&q)).or(cities.first()).map(|c| c.to_string()).unwrap_or_default()
}

/// Zones whose display name or key contains every word of the query.
pub fn search_zones(query: &str) -> Vec<&'static Zone> {
    let words: Vec<String> = query.to_lowercase().split_whitespace().map(String::from).collect();
    zones()
        .iter()
        .filter(|z| {
            let hay = format!("{} {}", z.display, z.key).to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .collect()
}

pub fn offset_label(min: i32) -> String {
    format!("UTC{}{:02}:{:02}", if min < 0 { '−' } else { '+' }, min.abs() / 60, min.abs() % 60)
}

// ---------------- hotkey ----------------

pub const HOTKEY_ID: i32 = 1;
pub const OCR_HOTKEY_ID: i32 = 2;
pub const ASK_HOTKEY_ID: i32 = 3;

/// Ctrl+Alt+Space: the Ask bar.
pub fn set_ask_hotkey(hwnd: HWND, on: bool) {
    unsafe {
        let _ = UnregisterHotKey(Some(hwnd), ASK_HOTKEY_ID);
        if on {
            let _ = RegisterHotKey(Some(hwnd), ASK_HOTKEY_ID, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, 0x20);
        }
    }
}

/// Encrypt a secret for this Windows user (DPAPI), as hex for the settings file.
pub fn protect(s: &str) -> String {
    use windows::Win32::Security::Cryptography::*;
    if s.is_empty() {
        return String::new();
    }
    unsafe {
        let inp = CRYPT_INTEGER_BLOB { cbData: s.len() as u32, pbData: s.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        if CryptProtectData(&inp, windows::core::PCWSTR::null(), None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).is_err() {
            return String::new();
        }
        let hex = std::slice::from_raw_parts(out.pbData, out.cbData as usize).iter().map(|b| format!("{b:02x}")).collect();
        let _ = windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(out.pbData as _)));
        hex
    }
}

pub fn unprotect(hex: &str) -> Option<String> {
    use windows::Win32::Security::Cryptography::*;
    // ASCII only: byte-pair slicing below would split a multibyte char of a corrupt config and panic.
    if hex.is_empty() || !hex.len().is_multiple_of(2) || !hex.is_ascii() {
        return None;
    }
    let bytes: Vec<u8> = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16)).collect::<std::result::Result<_, _>>().ok()?;
    unsafe {
        let inp = CRYPT_INTEGER_BLOB { cbData: bytes.len() as u32, pbData: bytes.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        CryptUnprotectData(&inp, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).ok()?;
        let s = String::from_utf8(std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec()).ok();
        let _ = windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(out.pbData as _)));
        s
    }
}

/// Windows display language tag, e.g. "en-US".
pub fn user_language() -> String {
    let mut buf = [0u16; 85];
    let n = unsafe { windows::Win32::Globalization::GetUserDefaultLocaleName(&mut buf) };
    if n > 1 { String::from_utf16_lossy(&buf[..n as usize - 1]) } else { "en-US".into() }
}

/// Ctrl+Alt+T: copy text from the screen.
pub fn set_ocr_hotkey(hwnd: HWND, on: bool) {
    unsafe {
        let _ = UnregisterHotKey(Some(hwnd), OCR_HOTKEY_ID);
        if on {
            let _ = RegisterHotKey(Some(hwnd), OCR_HOTKEY_ID, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, b'T' as u32);
        }
    }
}

pub fn set_hotkey(hwnd: HWND, on: bool) {
    unsafe {
        let _ = UnregisterHotKey(Some(hwnd), HOTKEY_ID);
        if on {
            let _ = RegisterHotKey(Some(hwnd), HOTKEY_ID, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, b'N' as u32);
        }
    }
}

/// A program's own name from its version info ("Windows Terminal" for WindowsTerminal.exe), as
/// Task Manager shows it. Cached: the bar asks on every change of the app in front.
pub fn file_description(path: &str) -> Option<String> {
    use std::collections::HashMap;
    use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
    thread_local! {
        static CACHE: std::cell::RefCell<HashMap<String, Option<String>>> = std::cell::RefCell::new(HashMap::new());
    }
    if let Some(hit) = CACHE.with(|c| c.borrow().get(path).cloned()) {
        return hit;
    }
    let found = (|| unsafe {
        let p = HSTRING::from(path);
        let size = GetFileVersionInfoSizeW(&p, None);
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        GetFileVersionInfoW(&p, None, size, buf.as_mut_ptr() as _).ok()?;
        let query = |key: &str| -> Option<(*const u8, u32)> {
            let (mut ptr, mut len) = (std::ptr::null_mut(), 0u32);
            VerQueryValueW(buf.as_ptr() as _, &HSTRING::from(key), &mut ptr, &mut len).as_bool().then_some((ptr as *const u8, len))
        };
        // The first language the file has, else US English in Unicode.
        let lang = match query(r"\VarFileInfo\Translation") {
            Some((t, n)) if n >= 4 => {
                let w = std::slice::from_raw_parts(t as *const u16, 2);
                format!("{:04x}{:04x}", w[0], w[1])
            }
            _ => "040904b0".to_string(),
        };
        let (s, n) = query(&format!(r"\StringFileInfo\{lang}\FileDescription"))?;
        let w = std::slice::from_raw_parts(s as *const u16, n as usize);
        let text = String::from_utf16_lossy(w).trim_end_matches('\0').trim().to_string();
        (!text.is_empty()).then_some(text)
    })();
    CACHE.with(|c| c.borrow_mut().insert(path.to_string(), found.clone()));
    found
}

#[cfg(test)]
mod tests {
    /// build.rs embeds the logo kit's app icon (1) and both tray marks (2: light taskbar, 3: dark).
    #[test]
    fn the_app_and_tray_icons_are_embedded() {
        use windows::Win32::UI::Controls::{LoadIconMetric, LIM_SMALL};
        assert!(super::app_icon().is_some());
        let inst = unsafe { super::GetModuleHandleW(None) }.unwrap();
        for id in [2u16, 3] {
            let icon = unsafe { LoadIconMetric(Some(inst.into()), super::PCWSTR::from_raw(id as usize as *const u16), LIM_SMALL) };
            let icon = icon.unwrap_or_else(|e| panic!("tray icon {id}: {e}"));
            let _ = unsafe { super::DestroyIcon(icon) };
        }
    }

    #[test]
    fn the_dock_takes_drops_the_way_their_source_allows() {
        use windows::Win32::System::Ole::*;
        assert_eq!(super::allowed(DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_LINK.0)), DROPEFFECT_COPY);
        assert_eq!(super::allowed(DROPEFFECT_LINK), DROPEFFECT_LINK, "Start's apps");
        assert_eq!(super::allowed(DROPEFFECT_MOVE), DROPEFFECT_NONE, "the source would delete it");
        assert_eq!(super::allowed(DROPEFFECT_NONE), DROPEFFECT_NONE);
    }

    /// Fetches real app icons the way the dock does, crops them, and lays them side by side in
    /// `PIKO_SHOTS\icons.png` (each on a 96 px cell), printing how much of its canvas each icon
    /// filled before cropping.
    #[test]
    #[ignore = "reads this PC's apps; writes icons.png into PIKO_SHOTS"]
    fn native_dock_icons_come_out_the_same_size() {
        let Some(dir) = std::env::var_os("PIKO_SHOTS") else { return };
        use super::*;
        com_mta();
        let apps = crate::launcher::list();
        let want = ["Brave", "Visual Studio Code", "Terminal", "WhatsApp", "File Explorer", "Settings", "Microsoft Store", "Calculator", "Notepad", "Photos"];
        let mut paths: Vec<(String, String)> = want.iter().filter_map(|w| apps.iter().find(|a| a.name.eq_ignore_ascii_case(w)).map(|a| (a.name.clone(), crate::launcher::shell_path(&a.id)))).collect();
        paths.push(("Recycle Bin".into(), "shell:RecycleBinFolder".into()));
        for exe in [r"C:\Program Files\WindowsApps\Microsoft.WindowsTerminal_1.25.3131.0_x64__8wekyb3d8bbwe\WindowsTerminal.exe", r"C:\Windows\regedit.exe", r"C:\Program Files\NVIDIA Corporation\NVIDIA App\CEF\NVIDIA Overlay.exe"] {
            if std::path::Path::new(exe).exists() {
                paths.push((exe.rsplit(std::path::MAIN_SEPARATOR).next().unwrap().into(), exe.into()));
            }
        }
        paths.push(("Downloads".into(), format!(r"{}\Downloads", std::env::var("USERPROFILE").unwrap_or_default())));
        let cell = 96usize;
        let mut sheet = vec![0u8; cell * paths.len() * cell * 4];
        let sw = cell * paths.len();
        for (n, (name, path)) in paths.iter().enumerate() {
            let Some((w, h, px)) = thumb_flags(path, 256, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK) else {
                println!("{name}: no icon");
                continue;
            };
            let (tw, th, tp) = crate::app::normalize_icon(w, h, &px);
            let solid: Vec<(usize, usize)> = (0..(w * h) as usize).filter(|i| px[i * 4 + 3] > 128).map(|i| (i % w as usize, i / w as usize)).collect();
            let bw = solid.iter().map(|p| p.0).max().unwrap_or(0) - solid.iter().map(|p| p.0).min().unwrap_or(0) + 1;
            let bh = solid.iter().map(|p| p.1).max().unwrap_or(0) - solid.iter().map(|p| p.1).min().unwrap_or(0) + 1;
            println!("{name}: {w}x{h} -> {tw}x{th} (filled {:.0} %), solid box {bw}x{bh}, solid area {:.0} %", 100.0 * tw as f32 / w as f32, 100.0 * solid.len() as f32 / (w * h) as f32);
            // Nearest-neighbour into the cell, at 80 % of it (the dock's icon inside its tile).
            let side = cell * 8 / 10;
            let off = (cell - side) / 2;
            for y in 0..side {
                for x in 0..side {
                    let (sx, sy) = (x * tw as usize / side, y * th as usize / side);
                    let si = (sy * tw as usize + sx) * 4;
                    let di = ((off + y) * sw + n * cell + off + x) * 4;
                    sheet[di..di + 4].copy_from_slice(&tp[si..si + 4]);
                }
            }
        }
        // On grey, so the icons' own edges show.
        for p in sheet.as_chunks_mut::<4>().0 {
            let a = p[3] as u32;
            for c in &mut p[..3] {
                *c = (*c as u32 + 70 * (255 - a) / 255) as u8;
            }
            p[3] = 255;
        }
        let png = super::png_bytes(sw as u32, cell as u32, &sheet).expect("png");
        std::fs::write(std::path::PathBuf::from(dir).join("icons.png"), png).unwrap();
    }

    /// Dock icon probe: corner alpha of Store-app icons per size and flag.
    /// `cargo test icon_plate_probe -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn icon_plate_probe() {
        use windows::Win32::UI::Shell::*;
        super::com_mta();
        for id in ["windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel", "Microsoft.WindowsTerminal_8wekyb3d8bbwe!App", "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"] {
            let path = crate::launcher::shell_path(id);
            for size in [64, 112, 128, 256] {
                for (fname, flags) in [("bigger", SIIGBF_BIGGERSIZEOK), ("icononly", SIIGBF_ICONONLY), ("icon+bigger", SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK)] {
                    let r = super::thumb_flags(&path, size, flags);
                    let desc = r.map(|(w, h, px)| format!("{w}x{h} corner a={} rgb={:?}", px[3], &px[0..3])).unwrap_or("none".into());
                    println!("{:<14} {size:>3} {fname:<12} {desc}", id.split('_').next().unwrap_or(id));
                }
            }
        }
    }

    #[test]
    fn icons_keep_clean_edges() {
        use windows::Win32::Graphics::Imaging::*;
        use super::alpha_kind;
        let soft_white = [255u8, 255, 255, 90]; // straight: the colour is above its alpha
        assert_eq!(alpha_kind(&soft_white, false), WICBitmapUseAlpha);
        assert_eq!(alpha_kind(&[90, 90, 90, 90], false), WICBitmapUsePremultipliedAlpha);
        assert_eq!(alpha_kind(&[0, 0, 0, 90], true), WICBitmapUseAlpha, "icons always are");
        assert_eq!(alpha_kind(&[9, 9, 9, 0], true), WICBitmapIgnoreAlpha, "an opaque one without alpha");
        // A real one: premultiplied (no colour above its alpha), filling the size asked for.
        super::com_mta();
        let exe = std::env::var("SystemRoot").unwrap_or("C:\\Windows".into()) + "\\explorer.exe";
        let (w, h, px) = super::app_logo(&exe, 96).expect("an icon");
        assert_eq!((w, h), (96, 96));
        assert!(px.as_chunks::<4>().0.iter().all(|p| p[0].max(p[1]).max(p[2]) <= p[3]), "bright fringe");
        assert!(super::app_logo("C:\\no\\such.exe", 96).is_none());
        // A small icon framed on the big canvas is told from big art.
        let canvas = |solid: fn(usize, usize) -> bool| (256, 256, (0..256 * 256).flat_map(|i| [255, 255, 255, if solid(i % 256, i / 256) { 255 } else { 0 }]).collect::<Vec<u8>>());
        assert!(super::lost_on_canvas(&canvas(|x, y| x == 1 || (104..152).contains(&x) && (104..152).contains(&y))));
        assert!(!super::lost_on_canvas(&canvas(|x, y| x.abs_diff(128) + y.abs_diff(128) < 100)));
    }

    #[test]
    fn shell_thumbnails_for_images_and_apps() {
        super::com_mta();
        // A real PNG (made from a tiny BMP so the test needs no image files).
        let dir = std::env::temp_dir().join(format!("piko-thumb-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let src = dir.join("t.bmp");
        // 2x2 24-bit BMP.
        let mut bmp = vec![0x42, 0x4D, 70, 0, 0, 0, 0, 0, 0, 0, 54, 0, 0, 0, 40, 0, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 1, 0, 24, 0, 0, 0, 0, 0, 16, 0, 0, 0];
        bmp.extend([0u8; 16]);
        bmp.extend([255, 0, 0, 0, 255, 0, 0, 0, 0, 0, 255, 0, 255, 255, 255, 0]);
        std::fs::write(&src, &bmp).unwrap();
        let png = super::convert_image(&src.to_string_lossy(), true).expect("converted");
        assert!(super::thumb(&png, 96).is_some(), "PNG thumbnail");
        let exe = std::env::var("SystemRoot").unwrap_or("C:\\Windows".into()) + "\\System32\\notepad.exe";
        assert!(super::thumb(&exe, 96).is_some(), "program icon");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn read_text(d: &windows::Win32::System::Com::IDataObject) -> String {
        use windows::Win32::System::Com::*;
        use windows::Win32::System::Memory::*;
        use windows::Win32::System::Ole::*;
        unsafe {
            let fmt = FORMATETC { cfFormat: CF_UNICODETEXT.0, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
            let mut m = d.GetData(&fmt).expect("text format present");
            let g = m.u.hGlobal;
            let p = GlobalLock(g) as *const u16;
            let mut n = 0;
            while *p.add(n) != 0 {
                n += 1;
            }
            let out = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
            let _ = GlobalUnlock(g);
            ReleaseStgMedium(&mut m);
            out
        }
    }

    /// The payloads that drag-out hands to the shell: files carry CF_HDROP with
    /// the right path, clipboard items carry the exact text.
    #[test]
    fn drag_payloads() {
        unsafe {
            let _ = windows::Win32::System::Ole::OleInitialize(None);
        }
        let text = "héllo — Piko ✓";
        assert_eq!(read_text(&super::text_data(text).expect("text data object")), text);

        let path = std::env::temp_dir().join("piko-drag-test.txt");
        std::fs::write(&path, "x").unwrap();
        let p = path.to_string_lossy().to_string();
        let files = super::read_files(&super::file_data(&p).expect("file data object"));
        assert_eq!(files.len(), 1);
        // The same file, whichever form (8.3 or long) each side spells it in.
        let same = |a: &str| std::fs::canonicalize(a).ok();
        assert_eq!(same(&files[0]), same(&p), "{:?} vs {p}", files);
        assert!(same(&p).is_some());
        let _ = std::fs::remove_file(&path);
    }

    /// Hide → invisible + click-through; restore → exactly the original styles.
    #[test]
    fn flyout_ghosting_roundtrip() {
        use windows::Win32::UI::WindowsAndMessaging::*;
        unsafe {
            let h = CreateWindowExW(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, windows::core::w!("STATIC"), windows::core::w!("osd-test"), WS_POPUP, 0, 0, 10, 10, None, None, None, None).expect("test window");
            let before = GetWindowLongW(h, GWL_EXSTYLE) as u32;
            super::set_window_ghost(h, true);
            let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
            let mut a = 255u8;
            assert!(ex & WS_EX_LAYERED.0 != 0 && ex & WS_EX_TRANSPARENT.0 != 0);
            assert!(GetLayeredWindowAttributes(h, None, Some(&mut a), None).is_ok() && a == 0);
            super::set_window_ghost(h, true); // idempotent
            super::set_window_ghost(h, false);
            assert_eq!(GetWindowLongW(h, GWL_EXSTYLE) as u32, before);
            let _ = DestroyWindow(h);
        }
    }

    /// A real BMP converted to PNG and JPEG with Windows' codecs, then decoded back.
    #[test]
    fn images_convert_both_ways() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let dir = std::env::temp_dir().join("piko-convert-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 3x2 24-bit BMP, rows padded to 4 bytes, bottom-up.
        let (w, h) = (3u32, 2u32);
        let row = (w * 3).div_ceil(4) * 4;
        let mut b = Vec::new();
        b.extend_from_slice(b"BM");
        b.extend_from_slice(&(54 + row * h).to_le_bytes());
        b.extend_from_slice(&[0; 4]);
        b.extend_from_slice(&54u32.to_le_bytes());
        b.extend_from_slice(&40u32.to_le_bytes());
        b.extend_from_slice(&(w as i32).to_le_bytes());
        b.extend_from_slice(&(h as i32).to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&24u16.to_le_bytes());
        b.extend_from_slice(&[0; 24]);
        for _ in 0..h {
            for x in 0..w {
                b.extend_from_slice(&[(x * 80) as u8, 30, 200]);
            }
            b.extend_from_slice(&vec![0; (row - w * 3) as usize]);
        }
        let src = dir.join("pic.bmp");
        std::fs::write(&src, &b).unwrap();
        let png = super::convert_image(&src.to_string_lossy(), true).expect("png");
        let jpg = super::convert_image(&src.to_string_lossy(), false).expect("jpg");
        assert!(png.ends_with("pic.png") && jpg.ends_with("pic.jpg"));
        assert_eq!(&std::fs::read(&png).unwrap()[1..4], b"PNG");
        assert_eq!(&std::fs::read(&jpg).unwrap()[0..2], &[0xFF, 0xD8]);
        let again = super::convert_image(&src.to_string_lossy(), true).expect("png again");
        assert!(again.ends_with("pic (2).png"), "never overwrites: {again}");
        assert!(super::convert_image(&dir.join("nope.bmp").to_string_lossy(), true).is_none());
        assert!(!dir.join("nope.png").exists(), "no half-written file on failure");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn secrets_are_encrypted_at_rest() {
        let key = "AIzaTestKey-1234567890";
        let stored = super::protect(key);
        assert!(!stored.is_empty() && !stored.contains("AIza"), "never stored in plain text");
        assert_eq!(super::unprotect(&stored).as_deref(), Some(key));
        assert_eq!(super::unprotect("zz"), None);
        assert_eq!(super::unprotect("éé"), None, "non-ASCII never panics");
        assert_eq!(super::protect(""), "");
    }

    #[test]
    fn virtual_audio_is_ignored() {
        assert!(super::is_virtual_audio("Speakers (Nahimic VAD)"));
        assert!(super::is_virtual_audio("CABLE Input (VB-Audio Virtual Cable)"));
        assert!(!super::is_virtual_audio("Headphones (pro2)"));
        assert!(!super::is_virtual_audio("Speakers (ATK N9 Ultra dongle)"));
    }

    #[test]
    fn time_zones() {
        let z = super::zones();
        assert!(z.len() > 100, "{} zones", z.len());
        assert!(super::search_zones("tokyo").iter().any(|z| z.key == "Tokyo Standard Time"));
        assert_eq!(super::zone_offset_min("Tokyo Standard Time", 1_700_000_000_000), Some(540));
        assert_eq!(super::zone_offset_min("Eastern Standard Time", 1_720_000_000_000), Some(-240));
        assert_eq!(super::zone_offset_min("Eastern Standard Time", 1_705_000_000_000), Some(-300));
        assert_eq!(super::zone_city("(UTC+09:00) Osaka, Sapporo, Tokyo", "tok"), "Tokyo");
        assert_eq!(super::offset_label(345), "UTC+05:45");
    }

    #[test]
    fn consent_names() {
        assert_eq!(super::consent_app_name("C:#Program Files#Zoom#bin#Zoom.exe"), "Zoom");
        assert_eq!(super::consent_app_name("Microsoft.WindowsCamera_8wekyb3d8bbwe"), "WindowsCamera");
        assert_eq!(super::consent_app_name("Discord"), "Discord");
    }
}
