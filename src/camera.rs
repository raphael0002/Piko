//! Camera mirror: a quick live look at yourself in the notch (NotchNook and
//! boring.notch have one). The camera runs only while the mirror is open; a
//! worker thread owns the capture, frames arrive as `WM_APP_CAMFRAME`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::Mutex;

/// One preview frame: premultiplied BGRA, already mirrored and scaled down.
pub struct Frame {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

/// Why the mirror can't show anything.
pub enum CamError {
    NoCamera,
    Blocked,
    Busy,
}

static STOP: Mutex<Option<mpsc::Sender<()>>> = Mutex::new(None);
/// Bumped on every start/stop so a late frame from an old session is dropped.
static SESSION: AtomicU64 = AtomicU64::new(0);

/// Start the camera (no-op if it's already on).
pub fn start() {
    let Ok(mut stop) = STOP.lock() else { return };
    if stop.is_some() {
        return;
    }
    let (tx, rx) = mpsc::channel::<()>();
    *stop = Some(tx);
    let session = SESSION.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        crate::sys::com_mta();
        match open(session) {
            Ok((capture, reader)) => {
                let _ = rx.recv(); // until stop()
                if let Ok(op) = reader.StopAsync() {
                    let _ = op.join();
                }
                let _ = capture.Close();
            }
            Err(e) => {
                crate::sys::post(crate::sys::WM_APP_CAMERR, e);
                if let Ok(mut s) = STOP.lock() {
                    *s = None;
                }
            }
        }
    });
}

/// Turn the camera off.
pub fn stop() {
    SESSION.fetch_add(1, Ordering::SeqCst);
    if let Ok(mut s) = STOP.lock() {
        if let Some(tx) = s.take() {
            let _ = tx.send(());
        }
    }
}

fn open(session: u64) -> Result<(windows::Media::Capture::MediaCapture, windows::Media::Capture::Frames::MediaFrameReader), CamError> {
    use windows::Foundation::TypedEventHandler;
    use windows::Media::Capture::Frames::*;
    use windows::Media::Capture::*;
    let settings = MediaCaptureInitializationSettings::new().map_err(|_| CamError::NoCamera)?;
    let _ = settings.SetStreamingCaptureMode(StreamingCaptureMode::Video);
    let _ = settings.SetMemoryPreference(MediaCaptureMemoryPreference::Cpu);
    // Shared: a video call that already has the camera keeps working.
    let _ = settings.SetSharingMode(MediaCaptureSharingMode::SharedReadOnly);
    let capture = MediaCapture::new().map_err(|_| CamError::NoCamera)?;
    if let Err(e) = capture.InitializeWithSettingsAsync(&settings).and_then(|op| op.join()) {
        // E_ACCESSDENIED: Windows privacy settings block desktop apps from the camera.
        return Err(if e.code().0 as u32 == 0x8007_0005 { CamError::Blocked } else { CamError::NoCamera });
    }
    let source = capture
        .FrameSources()
        .map_err(|_| CamError::NoCamera)?
        .into_iter()
        .filter_map(|kv| kv.Value().ok())
        .find(|s| s.Info().and_then(|i| i.SourceKind()).is_ok_and(|k| k == MediaFrameSourceKind::Color))
        .ok_or(CamError::NoCamera)?;
    let reader = capture
        .CreateFrameReaderWithSubtypeAsync(&source, &windows::core::HSTRING::from("BGRA8"))
        .and_then(|op| op.join())
        .map_err(|_| CamError::Busy)?;
    let _ = reader.SetAcquisitionMode(MediaFrameReaderAcquisitionMode::Realtime);
    reader
        .FrameArrived(&TypedEventHandler::<MediaFrameReader, MediaFrameArrivedEventArgs>::new(move |r, _| {
            if SESSION.load(Ordering::SeqCst) != session {
                return Ok(());
            }
            if let Some(r) = r.as_ref() {
                if let Some(f) = r.TryAcquireLatestFrame().ok().and_then(|f| grab(&f)) {
                    crate::sys::post(crate::sys::WM_APP_CAMFRAME, f);
                }
            }
            Ok(())
        }))
        .map_err(|_| CamError::Busy)?;
    match reader.StartAsync().and_then(|op| op.join()) {
        Ok(s) if s == MediaFrameReaderStartStatus::Success => Ok((capture, reader)),
        _ => Err(CamError::Busy),
    }
}

/// Copy one frame out as a small mirrored BGRA image.
fn grab(f: &windows::Media::Capture::Frames::MediaFrameReference) -> Option<Frame> {
    use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
    let sb = f.VideoMediaFrame().ok()?.SoftwareBitmap().ok()?;
    let sb = SoftwareBitmap::ConvertWithAlpha(&sb, BitmapPixelFormat::Bgra8, BitmapAlphaMode::Premultiplied).ok()?;
    let (w, h) = (sb.PixelWidth().ok()? as u32, sb.PixelHeight().ok()? as u32);
    let buf = windows::Storage::Streams::Buffer::Create(w * h * 4).ok()?;
    sb.CopyToBuffer(&buf).ok()?;
    let mut bytes = windows::core::Array::<u8>::new();
    windows::Security::Cryptography::CryptographicBuffer::CopyToByteArray(&buf, &mut bytes).ok()?;
    Some(shrink_mirror(&bytes, w, h, 480))
}

/// Scale to at most `max_w` wide (nearest neighbour) and flip left-right, so the
/// preview behaves like a mirror. Alpha is forced opaque.
pub fn shrink_mirror(px: &[u8], w: u32, h: u32, max_w: u32) -> Frame {
    let (w, h) = (w.max(1) as usize, h.max(1) as usize);
    let scale = (max_w as f32 / w as f32).min(1.0);
    let (tw, th) = (((w as f32 * scale) as usize).max(1), ((h as f32 * scale) as usize).max(1));
    let mut out = vec![0u8; tw * th * 4];
    for y in 0..th {
        let sy = (y * h / th).min(h - 1);
        for x in 0..tw {
            let sx = (w - 1) - (x * w / tw).min(w - 1); // mirrored
            let s = (sy * w + sx) * 4;
            let d = (y * tw + x) * 4;
            if s + 3 < px.len() {
                out[d..d + 3].copy_from_slice(&px[s..s + 3]);
            }
            out[d + 3] = 255;
        }
    }
    Frame { w: tw as u32, h: th as u32, px: out }
}

#[cfg(test)]
mod tests {
    #[test]
    fn preview_is_mirrored_and_scaled() {
        // 4x1: red, green, blue, white (BGRA)
        let px = [0, 0, 255, 255, 0, 255, 0, 255, 255, 0, 0, 255, 255, 255, 255, 255];
        let f = super::shrink_mirror(&px, 4, 1, 4);
        assert_eq!((f.w, f.h), (4, 1));
        assert_eq!(&f.px[0..4], &[255, 255, 255, 255], "white (rightmost) comes first: mirrored");
        assert_eq!(&f.px[12..16], &[0, 0, 255, 255], "red ends up last");
        let small = super::shrink_mirror(&vec![10u8; 1920 * 1080 * 4], 1920, 1080, 480);
        assert_eq!((small.w, small.h), (480, 270), "scaled to the preview size, aspect kept");
        assert!(small.px.chunks(4).all(|p| p[3] == 255));
    }
}
