//! The Bluetooth LE "someone nearby wants to share" beacon. Android phones don't
//! advertise their Quick Share mDNS service until they hear it (NearDrop PROTOCOL.md):
//! service data for UUID 0xFE2C = `fc 12 8e 01 42`, 9 zero bytes, 10 random bytes.
//! Published only while Islet looks for phones to send to.

use windows::Devices::Bluetooth::Advertisement::{BluetoothLEAdvertisementDataSection, BluetoothLEAdvertisementPublisher};
use windows::Storage::Streams::DataWriter;

/// AD type "Service Data – 16-bit UUID".
const SERVICE_DATA_16: u8 = 0x16;

pub struct Beacon(BluetoothLEAdvertisementPublisher);

impl Drop for Beacon {
    fn drop(&mut self) {
        let _ = self.0.Stop();
    }
}

pub fn payload() -> Vec<u8> {
    let mut v = vec![0x2C, 0xFE]; // UUID 0xFE2C, little-endian
    v.extend_from_slice(&[0xFC, 0x12, 0x8E, 0x01, 0x42]);
    v.extend_from_slice(&[0; 9]);
    v.extend_from_slice(&super::secure::random::<10>());
    v
}

/// Start the beacon. None when there's no Bluetooth (or it's off): sending then only
/// finds phones that are already visible.
pub fn start() -> Option<Beacon> {
    let w = DataWriter::new().ok()?;
    w.WriteBytes(&payload()).ok()?;
    let section = BluetoothLEAdvertisementDataSection::Create(SERVICE_DATA_16, &w.DetachBuffer().ok()?).ok()?;
    let p = BluetoothLEAdvertisementPublisher::new().ok()?;
    p.Advertisement().ok()?.DataSections().ok()?.Append(&section).ok()?;
    p.Start().ok()?;
    super::trace("ble beacon on");
    Some(Beacon(p))
}

#[cfg(test)]
mod tests {
    #[test]
    fn payload_shape() {
        let p = super::payload();
        assert_eq!(p.len(), 26); // + 2 header bytes + 3 flag bytes = 31: fits a legacy advertisement
        assert_eq!(&p[..7], &[0x2C, 0xFE, 0xFC, 0x12, 0x8E, 0x01, 0x42]);
    }
}
