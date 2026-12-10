//! The quick panel's switches: Wi-Fi and Bluetooth (Windows.Devices.Radios), brightness (the
//! power scheme, as the Settings slider does), the microphone, dark mode, power saver, keep-awake and the
//! screen snip. Each call is cheap or runs off the UI thread; radio state comes back as
//! `WM_APP_QUICK` (Box<Radios>).

use windows::core::{GUID, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Radio switches present on this PC: None = no such radio.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Radios {
    pub wifi: Option<bool>,
    pub bluetooth: Option<bool>,
}

/// Read the radios off the UI thread; posts `WM_APP_QUICK`.
pub fn read_radios() {
    std::thread::spawn(|| {
        crate::sys::com_mta();
        crate::sys::post(crate::sys::WM_APP_QUICK, radios().unwrap_or_default());
    });
}

fn radios() -> windows::core::Result<Radios> {
    use windows::Devices::Radios::{Radio, RadioKind, RadioState};
    let mut r = Radios::default();
    for radio in Radio::GetRadiosAsync()?.join()? {
        let on = radio.State()? == RadioState::On;
        match radio.Kind()? {
            k if k == RadioKind::WiFi => r.wifi = Some(on),
            k if k == RadioKind::Bluetooth => r.bluetooth = Some(on),
            _ => {}
        }
    }
    Ok(r)
}

/// Turn the Wi-Fi or Bluetooth radio on or off, then report the new state.
pub fn set_radio(bluetooth: bool, on: bool) {
    std::thread::spawn(move || {
        crate::sys::com_mta();
        let _ = (|| -> windows::core::Result<()> {
            use windows::Devices::Radios::{Radio, RadioKind, RadioState};
            let _ = Radio::RequestAccessAsync()?.join()?;
            let want = if bluetooth { RadioKind::Bluetooth } else { RadioKind::WiFi };
            for radio in Radio::GetRadiosAsync()?.join()? {
                if radio.Kind()? == want {
                    let _ = radio.SetStateAsync(if on { RadioState::On } else { RadioState::Off })?.join();
                }
            }
            Ok(())
        })();
        crate::sys::post(crate::sys::WM_APP_QUICK, radios().unwrap_or_default());
    });
}

// Power scheme: Display subgroup / brightness (what Settings → Display writes).
const VIDEO_SUBGROUP: GUID = GUID::from_u128(0x7516b95f_f776_4464_8c53_06167f40cc99);
const VIDEO_BRIGHTNESS: GUID = GUID::from_u128(0xaded5e82_b909_4619_9949_f5d71dac0bcb);

/// Brightness from a drag: applied on a worker that always jumps to the newest value, so the
/// UI never waits on the power-scheme write (~30-80 ms each) and the slider stays fluid.
pub fn set_brightness_soon(pct: u32) {
    static PENDING: std::sync::Mutex<(Option<u32>, bool)> = std::sync::Mutex::new((None, false));
    let Ok(mut p) = PENDING.lock() else { return };
    p.0 = Some(pct);
    if p.1 {
        return; // the worker will pick it up
    }
    p.1 = true;
    drop(p);
    std::thread::spawn(|| loop {
        let next = match PENDING.lock() {
            Ok(mut p) => match p.0.take() {
                Some(v) => v,
                None => {
                    p.1 = false;
                    return;
                }
            },
            Err(_) => return,
        };
        set_brightness(next);
    });
}

/// The built-in display's brightness (0–100) as the active power plan holds it, for the power
/// source in use: what `set_brightness` writes and Windows keeps in step with the display. The
/// change notification alone can report 0 (some GPU setups), so the sliders read this when shown.
pub fn read_brightness() -> Option<u32> {
    use windows::Win32::System::Power::*;
    let ac = crate::sys::battery().2 || !crate::sys::battery().0;
    unsafe {
        let mut scheme: *mut GUID = std::ptr::null_mut();
        if PowerGetActiveScheme(None, &mut scheme).is_err() || scheme.is_null() {
            return None;
        }
        let mut v = 0u32;
        let ok = if ac {
            PowerReadACValueIndex(None, Some(scheme), Some(&VIDEO_SUBGROUP), Some(&VIDEO_BRIGHTNESS), &mut v).0 == 0
        } else {
            PowerReadDCValueIndex(None, Some(scheme), Some(&VIDEO_SUBGROUP), Some(&VIDEO_BRIGHTNESS), &mut v) == 0
        };
        let _ = LocalFree(Some(HLOCAL(scheme as _)));
        ok.then_some(v.min(100))
    }
}

/// Set the built-in display's brightness (0–100). External monitors ignore this.
pub fn set_brightness(pct: u32) {
    use windows::Win32::System::Power::*;
    let pct = pct.min(100);
    unsafe {
        let mut scheme: *mut GUID = std::ptr::null_mut();
        if PowerGetActiveScheme(None, &mut scheme).is_ok() && !scheme.is_null() {
            let _ = PowerWriteACValueIndex(None, scheme, Some(&VIDEO_SUBGROUP), Some(&VIDEO_BRIGHTNESS), pct);
            let _ = PowerWriteDCValueIndex(None, scheme, Some(&VIDEO_SUBGROUP), Some(&VIDEO_BRIGHTNESS), pct);
            let _ = PowerSetActiveScheme(None, Some(scheme));
            let _ = LocalFree(Some(HLOCAL(scheme as _)));
        }
    }
}

const THEME_KEY: PCWSTR = windows::core::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");

fn reg_dword(name: PCWSTR) -> Option<u32> {
    let mut v = 0u32;
    let mut n = 4u32;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, THEME_KEY, name, RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as _), Some(&mut n)).ok().ok()? };
    Some(v)
}

/// Is the taskbar light (Windows mode, separate from apps)? Picks the tray icon's colour.
pub fn taskbar_light() -> bool {
    reg_dword(windows::core::w!("SystemUsesLightTheme")) == Some(1)
}

/// Is Windows in dark mode (apps)?
pub fn dark_mode() -> bool {
    reg_dword(windows::core::w!("AppsUseLightTheme")) == Some(0)
}

/// Switch apps and the taskbar between light and dark, and tell every window.
pub fn set_dark_mode(dark: bool) {
    let v: u32 = if dark { 0 } else { 1 };
    unsafe {
        for name in [windows::core::w!("AppsUseLightTheme"), windows::core::w!("SystemUsesLightTheme")] {
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, THEME_KEY, name, REG_DWORD.0, Some(&v as *const _ as _), 4);
        }
    }
    // Off the UI thread: Piko's own windows then hear it as a normal message (and restyle),
    // and a hung app can't hold the click up.
    std::thread::spawn(|| {
        let topic = HSTRING::from("ImmersiveColorSet");
        unsafe {
            let _ = SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), LPARAM(topic.as_ptr() as isize), SMTO_ABORTIFHUNG, 300, None);
        }
    });
}

/// Holds the screen still for a theme switch: a picture of every display goes on top (click-through)
/// and, once the change behind it has painted, fades away, so Windows, every app and Piko cross-fade
/// to the new look together instead of repainting one by one. Returns once the picture shows (or
/// None: make the change at once); drop the returned value when the change is made.
pub fn freeze_screen() -> Option<std::sync::mpsc::Sender<()>> {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc::channel, Arc};
    use std::time::Duration;
    let (shown_tx, shown_rx) = channel::<()>();
    let (go_tx, go_rx) = channel::<()>();
    let late = Arc::new(AtomicBool::new(false));
    let late2 = late.clone();
    std::thread::Builder::new()
        .name("piko-crossfade".into())
        .spawn(move || unsafe { crossfade(shown_tx, go_rx, late2) })
        .ok()?;
    let shown = shown_rx.recv_timeout(Duration::from_millis(250)).is_ok();
    late.store(!shown, Ordering::SeqCst);
    shown.then_some(go_tx)
}

unsafe extern "system" fn fade_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(h, m, w, l) }
}

unsafe fn crossfade(shown: std::sync::mpsc::Sender<()>, go: std::sync::mpsc::Receiver<()>, late: std::sync::Arc<std::sync::atomic::AtomicBool>) {
    use windows::Win32::Graphics::Dwm::DwmFlush;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
    SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let (x, y) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
    let (w, h) = (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN));
    if w <= 0 || h <= 0 {
        return;
    }
    let screen = GetDC(None);
    let mem = CreateCompatibleDC(Some(screen));
    let bmp = CreateCompatibleBitmap(screen, w, h);
    let old = SelectObject(mem, bmp.into());
    let hwnd = (|| {
        // CAPTUREBLT: layered windows (menus) are in the picture too.
        BitBlt(mem, 0, 0, w, h, Some(screen), x, y, SRCCOPY | CAPTUREBLT).ok()?;
        let inst = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).ok()?;
        let class = windows::core::w!("PikoCrossfade");
        let wc = WNDCLASSW { lpfnWndProc: Some(fade_proc), hInstance: inst.into(), lpszClassName: class, ..Default::default() };
        RegisterClassW(&wc); // fails harmlessly once registered
        let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        CreateWindowExW(ex, class, None, WS_POPUP, x, y, w, h, None, None, Some(inst.into()), None).ok()
    })();
    let blend = |a: u8| BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: a, AlphaFormat: 0 };
    if let Some(hwnd) = hwnd {
        let shot = UpdateLayeredWindow(hwnd, Some(screen), Some(&POINT { x, y }), Some(&SIZE { cx: w, cy: h }), Some(mem), Some(&POINT::default()), COLORREF(0), Some(&blend(255)), ULW_ALPHA).is_ok();
        if shot && !late.load(std::sync::atomic::Ordering::SeqCst) {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = DwmFlush(); // on screen before anything changes under it
            let _ = shown.send(());
            let pump = || {
                let mut m = MSG::default();
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&m);
                }
            };
            // The change, then a moment for Windows and the apps to repaint (most take ~150 ms).
            let _ = go.recv_timeout(std::time::Duration::from_secs(2));
            let hold = std::time::Instant::now();
            while hold.elapsed().as_millis() < 220 {
                pump();
                let _ = DwmFlush();
            }
            // Then the old look fades out (ease-out, 300 ms).
            let start = std::time::Instant::now();
            loop {
                pump();
                let t = (start.elapsed().as_secs_f32() / 0.3).min(1.0);
                let k = 1.0 - (1.0 - t) * (1.0 - t);
                let _ = UpdateLayeredWindow(hwnd, None, None, None, None, None, COLORREF(0), Some(&blend(((1.0 - k) * 255.0).round() as u8)), ULW_ALPHA);
                if t >= 1.0 {
                    break;
                }
                let _ = DwmFlush();
            }
        }
        let _ = DestroyWindow(hwnd);
    }
    SelectObject(mem, old);
    let _ = DeleteObject(bmp.into());
    let _ = DeleteDC(mem);
    ReleaseDC(None, screen);
}

/// Windows' power modes (Settings ▸ Power): "Best power efficiency"; Balanced is the zero GUID.
const EFFICIENCY: GUID = GUID::from_u128(0x961cc777_2547_4f9d_8174_7d86181b8a7a);
const ENERGY_SAVER: GUID = GUID::from_u128(0xde830923_a562_41af_a086_e3a2c6bad2da);
/// The battery charge below which energy saver turns on by itself.
const SAVER_THRESHOLD: GUID = GUID::from_u128(0xe69653ca_cf7f_4f05_aa73_cb833fa90ad4);

#[link(name = "powrprof", kind = "raw-dylib")]
unsafe extern "system" {
    fn PowerGetEffectiveOverlayScheme(mode: *mut GUID) -> u32;
    fn PowerSetActiveOverlayScheme(mode: *const GUID) -> u32;
}

thread_local! {
    /// The power mode and energy-saver threshold power saver replaced, to put back.
    static BEFORE_SAVER: std::cell::Cell<Option<(GUID, u32)>> = const { std::cell::Cell::new(None) };
}

/// Power saver is on: Windows runs in its "Best power efficiency" mode.
pub fn power_saver() -> bool {
    let mut mode = GUID::zeroed();
    unsafe { PowerGetEffectiveOverlayScheme(&mut mode) == 0 && mode == EFFICIENCY }
}

/// Power saver: Windows' "Best power efficiency" power mode, and energy saver whenever the PC runs
/// on battery (its threshold at 100 %). Off puts both back as they were (Balanced and 30 %, the
/// defaults, if Piko restarted meanwhile). No administrator needed.
pub fn set_power_saver(on: bool) {
    use windows::Win32::System::Power::*;
    unsafe {
        let mut scheme: *mut GUID = std::ptr::null_mut();
        if PowerGetActiveScheme(None, &mut scheme).is_err() || scheme.is_null() {
            return;
        }
        let mut threshold = 0u32;
        let _ = PowerReadDCValueIndex(None, Some(scheme), Some(&ENERGY_SAVER), Some(&SAVER_THRESHOLD), &mut threshold);
        if on {
            let mut mode = GUID::zeroed();
            if PowerGetEffectiveOverlayScheme(&mut mode) == 0 && mode != EFFICIENCY {
                BEFORE_SAVER.set(Some((mode, threshold)));
            }
            PowerSetActiveOverlayScheme(&EFFICIENCY);
            let _ = PowerWriteDCValueIndex(None, scheme, Some(&ENERGY_SAVER), Some(&SAVER_THRESHOLD), 100);
        } else {
            let (mode, was) = BEFORE_SAVER.take().unwrap_or((GUID::zeroed(), 30));
            PowerSetActiveOverlayScheme(&mode);
            if threshold == 100 {
                let _ = PowerWriteDCValueIndex(None, scheme, Some(&ENERGY_SAVER), Some(&SAVER_THRESHOLD), was);
            }
        }
        let _ = PowerSetActiveScheme(None, Some(scheme));
        let _ = LocalFree(Some(HLOCAL(scheme as _)));
    }
}

/// Keep the PC and screen awake while on (call from the UI thread; it holds the request).
pub fn set_keep_awake(on: bool) {
    use windows::Win32::System::Power::*;
    unsafe {
        SetThreadExecutionState(if on { ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED } else { ES_CONTINUOUS });
    }
}

/// Is the default microphone muted? None = no microphone.
pub fn mic_muted() -> Option<bool> {
    mic().and_then(|ep| unsafe { ep.GetMute().ok().map(|m| m.as_bool()) })
}

pub fn set_mic_muted(muted: bool) {
    if let Some(ep) = mic() {
        unsafe {
            let _ = ep.SetMute(muted, std::ptr::null());
        }
    }
}

fn mic() -> Option<windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume> {
    use windows::Win32::Media::Audio::*;
    use windows::Win32::System::Com::*;
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let dev = devices.GetDefaultAudioEndpoint(eCapture, eCommunications).ok()?;
        dev.Activate(CLSCTX_ALL, None).ok()
    }
}

/// Windows' screen snip (the same as Win+Shift+S).
pub fn snip() {
    crate::sys::open_path("ms-screenclip:");
}

#[cfg(test)]
mod tests {
    /// Reading changes nothing and works without a window.
    #[test]
    fn reads_are_side_effect_free() {
        crate::sys::com_mta();
        let before = super::dark_mode();
        assert_eq!(super::dark_mode(), before);
        let _ = super::mic_muted();
        let _ = super::radios();
    }

    /// Changes Windows' power mode for a moment (`--ignored`): on, then back as it was.
    #[test]
    #[ignore]
    fn power_saver_switches_and_puts_everything_back() {
        use windows::Win32::System::Power::*;
        let threshold = || unsafe {
            let mut scheme: *mut windows::core::GUID = std::ptr::null_mut();
            assert!(PowerGetActiveScheme(None, &mut scheme).is_ok());
            let mut v = 0u32;
            let _ = PowerReadDCValueIndex(None, Some(scheme), Some(&super::ENERGY_SAVER), Some(&super::SAVER_THRESHOLD), &mut v);
            let _ = windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(scheme as _)));
            v
        };
        let before = (super::power_saver(), threshold());
        assert!(!before.0, "start with power saver off");
        super::set_power_saver(true);
        assert!(super::power_saver());
        assert_eq!(threshold(), 100);
        super::set_power_saver(false);
        assert_eq!((super::power_saver(), threshold()), before);
    }
}
