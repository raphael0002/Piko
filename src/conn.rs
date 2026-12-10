//! Wi-Fi and Bluetooth lists for the quick panel, through Windows' own APIs
//! (Windows.Devices.WiFi, Windows.Devices.Bluetooth / Enumeration). Everything runs on worker
//! threads; results come back as `WM_APP_CONN` (Box<ConnEvent>). A Wi-Fi password typed in the
//! notch goes straight to Windows (which stores it in the network profile); Perch keeps nothing.

use windows::core::{Error, IInspectable, Interface, Result as WinResult, GUID, HSTRING};
use windows::Devices::Enumeration::{
    DeviceInformation, DeviceInformationKind, DeviceInformationUpdate, DeviceWatcher,
};

#[derive(Clone, Debug, PartialEq)]
pub struct Net {
    pub ssid: String,
    pub bars: u8,
    pub secure: bool,
    pub connected: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bt {
    pub id: String,
    pub name: String,
    pub paired: bool,
    pub connected: bool,
}

pub enum ConnEvent {
    /// Networks, strongest first, or why there's no list (no adapter, no permission…).
    Wifi(Result<Vec<Net>, String>),
    /// Connecting to `ssid` finished: Ok, or "password" when one is needed, or an error.
    WifiJoined { ssid: String, result: Result<(), String> },
    /// Paired devices (and nearby unpaired ones after a scan).
    Bt { devices: Result<Vec<Bt>, String>, scan: bool },
    BtPaired { name: String, ok: bool },
}

fn post(e: ConnEvent) {
    crate::sys::post(crate::sys::WM_APP_CONN, e);
}

fn adapter() -> Result<windows::Devices::WiFi::WiFiAdapter, String> {
    use windows::Devices::WiFi::*;
    let access = WiFiAdapter::RequestAccessAsync().and_then(|o| o.join()).map_err(|_| "Wi-Fi isn't available".to_string())?;
    if access != WiFiAccessStatus::Allowed {
        return Err("Allow location for desktop apps in Windows Settings → Privacy → Location to list networks".into());
    }
    let list = WiFiAdapter::FindAllAdaptersAsync().and_then(|o| o.join()).map_err(|_| "No Wi-Fi adapter".to_string())?;
    list.GetAt(0).map_err(|_| "No Wi-Fi adapter".to_string())
}

fn connected_ssid(a: &windows::Devices::WiFi::WiFiAdapter) -> Option<String> {
    // The adapter can hand back the PC's wired profile ("Ethernet"): only a WLAN profile has an SSID.
    let p = a.NetworkAdapter().ok()?.GetConnectedProfileAsync().ok()?.join().ok()?;
    if !p.IsWlanConnectionProfile().ok()? {
        return None;
    }
    let ssid = p.WlanConnectionProfileDetails().ok()?.GetConnectedSsid().ok()?.to_string();
    (!ssid.is_empty()).then_some(ssid)
}

fn networks(a: &windows::Devices::WiFi::WiFiAdapter) -> Result<Vec<Net>, String> {
    use windows::Networking::Connectivity::NetworkAuthenticationType;
    let now = connected_ssid(a);
    let report = a.NetworkReport().map_err(|e| e.message().to_string())?;
    let mut out: Vec<Net> = Vec::new();
    for n in report.AvailableNetworks().map_err(|e| e.message().to_string())? {
        let ssid = n.Ssid().map(|s| s.to_string()).unwrap_or_default();
        if ssid.is_empty() || out.iter().any(|o| o.ssid == ssid) {
            continue; // hidden networks and duplicate access points
        }
        let secure = n.SecuritySettings().and_then(|s| s.NetworkAuthenticationType()).map_or(true, |t| t != NetworkAuthenticationType::Open80211 && t != NetworkAuthenticationType::None);
        out.push(Net { connected: now.as_deref() == Some(ssid.as_str()), ssid, bars: n.SignalBars().unwrap_or(0), secure });
    }
    out.sort_by(|a, b| b.connected.cmp(&a.connected).then(b.bars.cmp(&a.bars)).then(a.ssid.cmp(&b.ssid)));
    Ok(out)
}

/// Scan and list Wi-Fi networks.
pub fn scan_wifi() {
    std::thread::spawn(|| {
        crate::sys::com_mta();
        // Right after start-up, waking or the radio turning on, Windows can list no adapter yet
        // (or an empty report): try again a few times before saying so.
        let mut r = Err(String::new());
        for attempt in 0..4 {
            if attempt > 0 {
                std::thread::sleep(std::time::Duration::from_millis(600));
            }
            r = adapter().and_then(|a| {
                let _ = a.ScanAsync().and_then(|o| o.join());
                networks(&a)
            });
            if r.as_ref().is_ok_and(|l| !l.is_empty()) || r.as_ref().is_err_and(|e| e.starts_with("Allow")) {
                break;
            }
        }
        post(ConnEvent::Wifi(r));
    });
}

/// Join a network: with its saved profile, or with the password typed in the notch.
pub fn join_wifi(ssid: String, password: Option<String>) {
    std::thread::spawn(move || {
        crate::sys::com_mta();
        let result = join(&ssid, password.as_deref());
        post(ConnEvent::WifiJoined { ssid, result });
        if let Ok(a) = adapter() {
            post(ConnEvent::Wifi(networks(&a)));
        }
    });
}

fn join(ssid: &str, password: Option<&str>) -> Result<(), String> {
    use windows::Devices::WiFi::*;
    let a = adapter()?;
    let net = a
        .NetworkReport()
        .and_then(|r| r.AvailableNetworks())
        .map_err(|e| e.message().to_string())?
        .into_iter()
        .find(|n| n.Ssid().map(|s| s.to_string()).as_deref() == Ok(ssid))
        .ok_or("The network is out of range")?;
    let op = match password {
        Some(pw) => {
            let cred = windows::Security::Credentials::PasswordCredential::new().map_err(|e| e.message().to_string())?;
            cred.SetPassword(&HSTRING::from(pw)).map_err(|e| e.message().to_string())?;
            a.ConnectWithPasswordCredentialAsync(&net, WiFiReconnectionKind::Automatic, &cred)
        }
        None => a.ConnectAsync(&net, WiFiReconnectionKind::Automatic),
    };
    let status = op.and_then(|o| o.join()).and_then(|r| r.ConnectionStatus()).map_err(|e| e.message().to_string())?;
    match status {
        s if s == WiFiConnectionStatus::Success => Ok(()),
        s if s == WiFiConnectionStatus::InvalidCredential => Err("password".into()),
        s if s == WiFiConnectionStatus::NetworkNotAvailable => Err("The network is out of range".into()),
        s if s == WiFiConnectionStatus::Timeout => Err("Timed out".into()),
        _ => Err(if password.is_none() { "password".into() } else { "Couldn't connect".into() }),
    }
}

/// Paired Bluetooth devices (with whether each is connected); with `scan`, nearby ones too.
pub fn list_bt(scan: bool) {
    std::thread::spawn(move || {
        crate::sys::com_mta();
        post_bt(scan);
    });
}

const BT_KIND: DeviceInformationKind = DeviceInformationKind::AssociationEndpoint;
const BT_CONNECTED: &str = "System.Devices.Aep.IsConnected";
const BT_CONTAINER: &str = "System.Devices.Aep.ContainerId";

fn post_bt(scan: bool) {
    let devices = bt_devices(scan).map_err(|e| {
        if e.code() == windows::Win32::Foundation::E_ACCESSDENIED {
            "Windows denied access to Bluetooth."
        } else if scan {
            "Couldn't scan. Check that Bluetooth is on."
        } else {
            "Couldn't list Bluetooth devices."
        }
        .into()
    });
    post(ConnEvent::Bt { devices, scan });
}

fn bt_devices(scan: bool) -> WinResult<Vec<Bt>> {
    use windows::Foundation::IPropertyValue;
    use windows_collections::IIterable;

    // Scope discovery to Bluetooth Classic and LE. Keep paired devices even when absent.
    const PROTOCOLS: &str = r#"(System.Devices.Aep.ProtocolId:="{e0cbf06c-cd8b-4647-bb8a-263b43f0f974}" OR System.Devices.Aep.ProtocolId:="{bb7bb05e-5972-42b5-94fc-76eaa7084d49}")"#;
    const PAIRED: &str = "System.Devices.Aep.IsPaired:=System.StructuredQueryType.Boolean#True";
    const PRESENT: &str = "System.Devices.Aep.IsPresent:=System.StructuredQueryType.Boolean#True";
    let filter = if scan {
        HSTRING::from(format!("{PROTOCOLS} AND ({PAIRED} OR {PRESENT})"))
    } else {
        HSTRING::from(format!("{PROTOCOLS} AND {PAIRED}"))
    };
    let connected_key = HSTRING::from(BT_CONNECTED);
    let container_key = HSTRING::from(BT_CONTAINER);
    let properties = IIterable::from(vec![connected_key.clone(), container_key.clone()]);
    let devices = if scan {
        let watcher = DeviceInformation::CreateWatcherWithKindAqsFilterAndAdditionalProperties(
            &filter, &properties, BT_KIND,
        )?;
        discover_bt(&watcher)?
    } else {
        DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(
            &filter, &properties, BT_KIND,
        )?
        .join()?
        .into_iter()
        .collect()
    };
    let mut out: Vec<_> = devices
        .into_iter()
        .filter_map(|device| {
            let id = device.Id().ok()?.to_string();
            let name = device.Name().ok()?.to_string();
            let pairing = device.Pairing().ok()?;
            let paired = pairing.IsPaired().ok()?;
            if name.trim().is_empty() || (!paired && (!scan || !pairing.CanPair().unwrap_or(false))) {
                return None;
            }
            let properties = device.Properties().ok();
            let property = |key: &HSTRING| {
                properties.as_ref()?.Lookup(key).ok()?.cast::<IPropertyValue>().ok()
            };
            let connected = paired && property(&connected_key).is_some_and(|v| v.GetBoolean() == Ok(true));
            let container = property(&container_key)
                .and_then(|v| v.GetGuid().ok())
                .filter(|id| *id != GUID::zeroed());
            Some((Bt { id, name, paired, connected }, container))
        })
        .collect();
    out.sort_by(|(a, _), (b, _)| {
        b.connected.cmp(&a.connected)
            .then(b.paired.cmp(&a.paired))
            .then(a.name.cmp(&b.name))
            .then(a.id.cmp(&b.id))
    });
    // A device can expose both Classic and LE endpoints. Prefer the paired or connected
    // endpoint for that device. Two different devices can have the same display name.
    let mut seen = std::collections::HashSet::new();
    Ok(out.into_iter()
        .filter_map(|(device, container)| container.is_none_or(|id| seen.insert(id)).then_some(device))
        .collect())
}

fn discover_bt(watcher: &DeviceWatcher) -> WinResult<Vec<DeviceInformation>> {
    use std::collections::HashMap;
    use std::sync::mpsc::{channel, RecvTimeoutError};
    use std::time::{Duration, Instant};
    use windows::Foundation::TypedEventHandler;
    use windows::Win32::Foundation::E_FAIL;

    enum Event {
        Added(DeviceInformation),
        Updated(DeviceInformationUpdate),
        Removed(DeviceInformationUpdate),
        Stopped,
    }

    let (send, events) = channel();
    let added = send.clone();
    let updated = send.clone();
    let removed = send.clone();
    let added_token = watcher.Added(&TypedEventHandler::<DeviceWatcher, DeviceInformation>::new(move |_, d| {
        let _ = added.send(Event::Added(d.ok()?.clone()));
        Ok(())
    }))?;
    let updated_token = watcher.Updated(&TypedEventHandler::<DeviceWatcher, DeviceInformationUpdate>::new(move |_, d| {
        let _ = updated.send(Event::Updated(d.ok()?.clone()));
        Ok(())
    }))?;
    let removed_token = watcher.Removed(&TypedEventHandler::<DeviceWatcher, DeviceInformationUpdate>::new(move |_, d| {
        let _ = removed.send(Event::Removed(d.ok()?.clone()));
        Ok(())
    }))?;
    let stopped_token = watcher.Stopped(&TypedEventHandler::<DeviceWatcher, IInspectable>::new(move |_, _| {
        let _ = send.send(Event::Stopped);
        Ok(())
    }))?;

    let result = watcher.Start().and_then(|()| {
        // Initial enumeration is mostly cached results. Leave the watcher running for
        // an inquiry so it can report nearby devices and fill in their names.
        let deadline = Instant::now() + Duration::from_secs(12);
        let mut devices = HashMap::new();
        while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            match events.recv_timeout(remaining) {
                Ok(Event::Added(device)) => {
                    if let Ok(id) = device.Id() {
                        devices.insert(id, device);
                    }
                }
                Ok(Event::Updated(change)) => {
                    if let Some(device) = change.Id().ok().and_then(|id| devices.get(&id)) {
                        let _ = device.Update(&change);
                    }
                }
                Ok(Event::Removed(change)) => {
                    if let Ok(id) = change.Id() {
                        devices.remove(&id);
                    }
                }
                Err(RecvTimeoutError::Timeout) => break,
                Ok(Event::Stopped) | Err(RecvTimeoutError::Disconnected) => {
                    return Err(Error::new(E_FAIL, "Bluetooth discovery stopped early"));
                }
            }
        }
        watcher.Stop()?;
        Ok(devices.into_values().collect())
    });
    let _ = watcher.RemoveAdded(added_token);
    let _ = watcher.RemoveUpdated(updated_token);
    let _ = watcher.RemoveRemoved(removed_token);
    let _ = watcher.RemoveStopped(stopped_token);
    result
}

/// Pair a nearby device (headphones, speakers, mice…).
pub fn pair_bt(id: String, name: String) {
    std::thread::spawn(move || {
        crate::sys::com_mta();
        let ok = DeviceInformation::CreateFromIdAsyncWithKindAndAdditionalProperties(
            &HSTRING::from(id.as_str()), None, BT_KIND,
        )
            .and_then(|o| o.join())
            .and_then(|d| d.Pairing())
            .and_then(|p| p.PairAsync())
            .and_then(|o| o.join())
            .and_then(|r| r.Status())
            .is_ok_and(|s| {
                use windows::Devices::Enumeration::DevicePairingResultStatus as S;
                s == S::Paired || s == S::AlreadyPaired
            });
        post(ConnEvent::BtPaired { name, ok });
        post_bt(false);
    });
}

/// Connecting an already-paired device has no public API for apps; Windows' page does it.
pub fn open_bt_settings() {
    crate::sys::open_path("ms-settings:bluetooth");
}

pub fn open_wifi_settings() {
    crate::sys::open_path("ms-settings:network-wifi");
}

#[cfg(test)]
mod tests {
    /// Live, with the user's OK: rejoin the network the PC is already on (saved profile).
    /// `cargo test --release -- --ignored wifi_rejoin_live --nocapture`
    #[test]
    #[ignore]
    fn wifi_rejoin_live() {
        crate::sys::com_mta();
        let a = super::adapter().expect("adapter");
        let Some(now) = super::connected_ssid(&a) else {
            let networks = super::networks(&a).expect("Wi-Fi list");
            assert!(networks.iter().all(|n| !n.connected));
            println!("No active Wi-Fi connection to rejoin ({} visible networks).", networks.len());
            return;
        };
        let t = std::time::Instant::now();
        let r = super::join(&now, None);
        println!("rejoin {now:?}: {r:?} in {} ms; connected now: {:?}", t.elapsed().as_millis(), super::connected_ssid(&a));
        assert!(r.is_ok());
    }

    /// Live, with the user's OK: scan for nearby Bluetooth devices (pairs nothing).
    #[test]
    #[ignore]
    fn bt_scan_live() {
        crate::sys::com_mta();
        let t = std::time::Instant::now();
        let all = super::bt_devices(true).expect("Bluetooth discovery");
        let nearby = all.iter().filter(|b| !b.paired).count();
        println!("{} paired, {nearby} nearby unpaired devices in {} ms", all.len() - nearby, t.elapsed().as_millis());
        assert!(
            t.elapsed() >= std::time::Duration::from_secs(10),
            "scan ended before Bluetooth discovery had time to find nearby devices"
        );
    }

    #[test]
    #[ignore = "reads the Bluetooth and Wi-Fi radios; hangs on machines without them (CI)"]
    fn native_lists_are_readable() {
        crate::sys::com_mta();
        match super::bt_devices(false) {
            Ok(bt) => assert!(bt.iter().all(|b| b.paired && !b.name.is_empty())),
            // Windows can deny enumeration when tests run outside the interactive user's session.
            Err(e) => assert_eq!(e.code(), windows::Win32::Foundation::E_ACCESSDENIED, "{e}"),
        }
        match super::adapter() {
            Ok(a) => assert!(super::networks(&a).is_ok()),
            Err(e) => assert!(!e.is_empty()),
        }
    }
}
