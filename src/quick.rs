//! The quick panel's switches: Wi-Fi and Bluetooth (Windows.Devices.Radios), brightness (the
//! power scheme, as the Settings slider does), the microphone, dark mode, keep-awake and the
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
        let topic = HSTRING::from("ImmersiveColorSet");
        let _ = SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), LPARAM(topic.as_ptr() as isize), SMTO_ABORTIFHUNG, 300, None);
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
}
