//! Quick Share's secure channel: the UKEY2 handshake (P-256 ECDH, SHA-512
//! commitment), then every frame sealed as a SecureMessage: AES-256-CBC with
//! PKCS#7 padding, HMAC-SHA256 over the header and body, and a per-direction
//! sequence number starting at 1. Key derivation follows NearDrop's PROTOCOL.md
//! and Google's UKEY2 (HKDF-SHA256 over SHA-256 of the shared secret).

use std::io::{Error, ErrorKind, Read, Write};

use cbc::cipher::{block_padding::Pkcs7, BlockModeDecrypt, BlockModeEncrypt, KeyIvInit};
use prost::Message;
use ring::agreement::{self, EphemeralPrivateKey, UnparsedPublicKey, ECDH_P256};
use ring::digest::{digest, SHA256, SHA512};
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};

use super::wire::{self, read_frame, write_frame, ukey_type, OfflineFrame};

fn bad(why: &'static str) -> Error {
    Error::new(ErrorKind::InvalidData, why)
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    // ponytail: SystemRandom only fails if the OS RNG is gone; zeros would still not panic.
    let _ = SystemRandom::new().fill(&mut b);
    b
}

fn hkdf(ikm: &[u8], salt: &[u8], info: &[u8]) -> Result<[u8; 32], Error> {
    struct Len32;
    impl ring::hkdf::KeyType for Len32 {
        fn len(&self) -> usize {
            32
        }
    }
    let prk = ring::hkdf::Salt::new(ring::hkdf::HKDF_SHA256, salt).extract(ikm);
    let mut out = [0u8; 32];
    prk.expand(&[info], Len32).and_then(|okm| okm.fill(&mut out)).map_err(|_| bad("hkdf"))?;
    Ok(out)
}

/// The 4-digit code both screens show (Chromium nearby_sharing_service_impl.cc).
pub fn pin(auth: &[u8]) -> String {
    let (mut hash, mut mult) = (0i32, 1i32);
    for &b in auth {
        hash = (hash + (b as i8) as i32 * mult) % 9973;
        mult = (mult * 31) % 9973;
    }
    format!("{:04}", hash.abs())
}

// ---------------- public keys: Java BigInteger <-> fixed 32 bytes ----------------

/// A coordinate as Java's BigInteger reads it: positive, so a 0x00 goes in front of a high bit.
fn signed(c: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(33);
    if c.first().is_some_and(|b| b & 0x80 != 0) {
        v.push(0);
    }
    v.extend_from_slice(c);
    v
}

/// A BigInteger coordinate back to 32 bytes: drop sign/leading zeros, pad on the left.
fn fixed32(c: &[u8]) -> Option<[u8; 32]> {
    let start = c.iter().position(|&b| b != 0).unwrap_or(c.len());
    let s = c.get(start..)?;
    if s.len() > 32 {
        return None;
    }
    let mut out = [0u8; 32];
    out.get_mut(32 - s.len()..)?.copy_from_slice(s);
    Some(out)
}

/// Our uncompressed point (04 || x || y) as a serialized GenericPublicKey.
fn generic_key(point: &[u8]) -> Result<Vec<u8>, Error> {
    let (x, y) = (point.get(1..33).ok_or(bad("key"))?, point.get(33..65).ok_or(bad("key"))?);
    Ok(wire::GenericPublicKey { r#type: wire::EC_P256, ec_p256_public_key: Some(wire::EcP256PublicKey { x: signed(x), y: signed(y) }) }.encode_to_vec())
}

/// A serialized GenericPublicKey to an uncompressed point ring can check.
fn peer_point(bytes: &[u8]) -> Result<Vec<u8>, Error> {
    let k: wire::GenericPublicKey = wire::decode(bytes)?;
    let ec = k.ec_p256_public_key.filter(|_| k.r#type == wire::EC_P256).ok_or(bad("not a P-256 key"))?;
    let (x, y) = (fixed32(&ec.x).ok_or(bad("key x"))?, fixed32(&ec.y).ok_or(bad("key y"))?);
    let mut p = Vec::with_capacity(65);
    p.push(4);
    p.extend_from_slice(&x);
    p.extend_from_slice(&y);
    Ok(p)
}

// ---------------- the channel ----------------

pub struct Channel {
    enc: [u8; 32],
    dec: [u8; 32],
    send_mac: hmac::Key,
    recv_mac: hmac::Key,
    send_seq: i32,
    recv_seq: i32,
}

impl Channel {
    /// Seal a frame: D2D message (with our next sequence number) → CBC → HMAC.
    pub fn seal(&mut self, frame: &OfflineFrame) -> Result<Vec<u8>, Error> {
        self.send_seq = self.send_seq.checked_add(1).ok_or(bad("sequence overflow"))?;
        let d2d = wire::DeviceToDeviceMessage { message: Some(frame.encode_to_vec()), sequence_number: Some(self.send_seq) }.encode_to_vec();
        let iv: [u8; 16] = random();
        let body = cbc::Encryptor::<aes::Aes256>::new_from_slices(&self.enc, &iv).map_err(|_| bad("aes"))?.encrypt_padded_vec::<Pkcs7>(&d2d);
        let meta = wire::GcmMetadata { r#type: wire::DEVICE_TO_DEVICE_MESSAGE, version: Some(1) }.encode_to_vec();
        let header = wire::Header { signature_scheme: wire::HMAC_SHA256, encryption_scheme: wire::AES_256_CBC, iv: Some(iv.to_vec()), public_metadata: Some(meta) };
        let hb = wire::HeaderAndBody { header, body }.encode_to_vec();
        let signature = hmac::sign(&self.send_mac, &hb).as_ref().to_vec();
        Ok(wire::SecureMessage { header_and_body: hb, signature }.encode_to_vec())
    }

    /// Open a sealed frame: signature first (constant time), then decrypt, then the sequence number.
    pub fn open(&mut self, msg: &[u8]) -> Result<OfflineFrame, Error> {
        let sm: wire::SecureMessage = wire::decode(msg)?;
        hmac::verify(&self.recv_mac, &sm.header_and_body, &sm.signature).map_err(|_| bad("bad signature"))?;
        let hb: wire::HeaderAndBody = wire::decode(&sm.header_and_body)?;
        if hb.header.encryption_scheme != wire::AES_256_CBC || hb.header.signature_scheme != wire::HMAC_SHA256 {
            return Err(bad("unsupported scheme"));
        }
        let iv = hb.header.iv.as_deref().filter(|iv| iv.len() == 16).ok_or(bad("iv"))?;
        let plain = cbc::Decryptor::<aes::Aes256>::new_from_slices(&self.dec, iv).map_err(|_| bad("aes"))?.decrypt_padded_vec::<Pkcs7>(&hb.body).map_err(|_| bad("padding"))?;
        let d2d: wire::DeviceToDeviceMessage = wire::decode(&plain)?;
        let want = self.recv_seq.checked_add(1).ok_or(bad("sequence overflow"))?;
        if d2d.sequence_number != Some(want) {
            return Err(bad("wrong sequence number"));
        }
        self.recv_seq = want;
        wire::decode(d2d.message.as_deref().ok_or(bad("empty message"))?)
    }
}

/// Keys from the ECDH secret and the two first handshake messages (raw, no length prefix).
fn derive(key: EphemeralPrivateKey, peer: &[u8], m1: &[u8], m2: &[u8], server: bool) -> Result<(Channel, String), Error> {
    // DHS = SHA-256 of the 32-byte shared x coordinate (as Android's Java/BoringSSL produce it).
    let dhs = agreement::agree_ephemeral(key, &UnparsedPublicKey::new(&ECDH_P256, peer), |s| digest(&SHA256, s)).map_err(|_| bad("bad public key"))?;
    let info = [m1, m2].concat();
    let auth = hkdf(dhs.as_ref(), b"UKEY2 v1 auth", &info)?;
    let next = hkdf(dhs.as_ref(), b"UKEY2 v1 next", &info)?;
    let d2d_salt = digest(&SHA256, b"D2D");
    let sm_salt = digest(&SHA256, b"SecureMessage");
    let client = hkdf(&next, d2d_salt.as_ref(), b"client")?;
    let server_key = hkdf(&next, d2d_salt.as_ref(), b"server")?;
    let (c_enc, c_mac) = (hkdf(&client, sm_salt.as_ref(), b"ENC:2")?, hkdf(&client, sm_salt.as_ref(), b"SIG:1")?);
    let (s_enc, s_mac) = (hkdf(&server_key, sm_salt.as_ref(), b"ENC:2")?, hkdf(&server_key, sm_salt.as_ref(), b"SIG:1")?);
    let ((enc, smac), (dec, rmac)) = if server { ((s_enc, s_mac), (c_enc, c_mac)) } else { ((c_enc, c_mac), (s_enc, s_mac)) };
    let ch = Channel {
        enc,
        dec,
        send_mac: hmac::Key::new(hmac::HMAC_SHA256, &smac),
        recv_mac: hmac::Key::new(hmac::HMAC_SHA256, &rmac),
        send_seq: 0,
        recv_seq: 0,
    };
    Ok((ch, pin(&auth)))
}

fn new_key() -> Result<(EphemeralPrivateKey, Vec<u8>), Error> {
    let key = EphemeralPrivateKey::generate(&ECDH_P256, &SystemRandom::new()).map_err(|_| bad("keygen"))?;
    let public = key.compute_public_key().map_err(|_| bad("keygen"))?.as_ref().to_vec();
    Ok((key, public))
}

fn ukey(kind: i32, data: Vec<u8>) -> Vec<u8> {
    wire::Ukey2Message { message_type: Some(kind), message_data: Some(data) }.encode_to_vec()
}

fn read_ukey(rw: &mut impl Read, want: i32) -> Result<(Vec<u8>, Vec<u8>), Error> {
    let raw = read_frame(rw)?;
    let m: wire::Ukey2Message = wire::decode(&raw)?;
    if m.message_type != Some(want) {
        return Err(bad(if m.message_type == Some(ukey_type::ALERT) { "peer sent a UKEY2 alert" } else { "unexpected UKEY2 message" }));
    }
    let data = m.message_data.ok_or(bad("empty UKEY2 message"))?;
    Ok((raw, data))
}

/// Receiving side: answer the phone's ClientInit, check its ClientFinished against the commitment.
pub fn server(rw: &mut (impl Read + Write)) -> Result<(Channel, String), Error> {
    let (m1, data) = read_ukey(rw, ukey_type::CLIENT_INIT)?;
    let init: wire::Ukey2ClientInit = wire::decode(&data)?;
    if init.version != Some(1) || init.random.as_ref().map(Vec::len) != Some(32) || init.next_protocol.as_deref() != Some(wire::NEXT_PROTOCOL) {
        return Err(bad("unsupported UKEY2 client"));
    }
    let commitment = init.cipher_commitments.iter().find(|c| c.handshake_cipher == Some(wire::P256_SHA512)).and_then(|c| c.commitment.clone()).ok_or(bad("no P-256 commitment"))?;
    let (key, public) = new_key()?;
    let reply = wire::Ukey2ServerInit { version: Some(1), random: Some(random::<32>().to_vec()), handshake_cipher: Some(wire::P256_SHA512), public_key: Some(generic_key(&public)?) };
    let m2 = ukey(ukey_type::SERVER_INIT, reply.encode_to_vec());
    write_frame(rw, &m2)?;
    let (m3, data) = read_ukey(rw, ukey_type::CLIENT_FINISH)?;
    if digest(&SHA512, &m3).as_ref() != commitment.as_slice() {
        return Err(bad("commitment mismatch"));
    }
    let fin: wire::Ukey2ClientFinished = wire::decode(&data)?;
    let peer = peer_point(fin.public_key.as_deref().ok_or(bad("no client key"))?)?;
    derive(key, &peer, &m1, &m2, true)
}

/// Sending side: commit to our ClientFinished up front, then send it after the ServerInit.
pub fn client(rw: &mut (impl Read + Write)) -> Result<(Channel, String), Error> {
    let (key, public) = new_key()?;
    let fin = ukey(ukey_type::CLIENT_FINISH, wire::Ukey2ClientFinished { public_key: Some(generic_key(&public)?) }.encode_to_vec());
    let commitment = wire::CipherCommitment { handshake_cipher: Some(wire::P256_SHA512), commitment: Some(digest(&SHA512, &fin).as_ref().to_vec()) };
    let init = wire::Ukey2ClientInit { version: Some(1), random: Some(random::<32>().to_vec()), cipher_commitments: vec![commitment], next_protocol: Some(wire::NEXT_PROTOCOL.into()) };
    let m1 = ukey(ukey_type::CLIENT_INIT, init.encode_to_vec());
    write_frame(rw, &m1)?;
    let (m2, data) = read_ukey(rw, ukey_type::SERVER_INIT)?;
    let si: wire::Ukey2ServerInit = wire::decode(&data)?;
    if si.version != Some(1) || si.random.as_ref().map(Vec::len) != Some(32) || si.handshake_cipher != Some(wire::P256_SHA512) {
        return Err(bad("unsupported UKEY2 server"));
    }
    let peer = peer_point(si.public_key.as_deref().ok_or(bad("no server key"))?)?;
    write_frame(rw, &fin)?;
    derive(key, &peer, &m1, &m2, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};

    #[test]
    fn salts_match_neardrop() {
        let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02X}")).collect::<String>();
        assert_eq!(hex(digest(&SHA256, b"D2D").as_ref()), "82AA55A0D397F88346CA1CEE8D3909B95F13FA7DEB1D4AB38376B8256DA85510");
        assert_eq!(hex(digest(&SHA256, b"SecureMessage").as_ref()), "BF9D2A53C63616D75DB0A7165B91C1EF73E537F2427405FA23610A4BE657642E");
        // the mDNS service id is the first bytes of SHA256("NearbySharing")
        assert!(hex(digest(&SHA256, b"NearbySharing").as_ref()).starts_with("FC9F5ED42C8A"));
    }

    #[test]
    fn bigint_coordinates() {
        let hi = [0x80u8; 32];
        assert_eq!(signed(&hi).len(), 33);
        assert_eq!(fixed32(&signed(&hi)), Some(hi));
        let lo = [0x7Fu8; 32];
        assert_eq!(signed(&lo).len(), 32);
        // a short coordinate (leading zero bytes dropped by Java) pads back on the left
        let mut short = [0u8; 32];
        short[2..].copy_from_slice(&[0x11; 30]);
        assert_eq!(fixed32(&short[2..]), Some(short));
        assert_eq!(fixed32(&[1u8; 33]), None);
        assert_eq!(fixed32(&[]), Some([0u8; 32]));
    }

    #[test]
    fn pin_is_four_digits_and_signed() {
        assert_eq!(pin(&[]), "0000");
        assert_eq!(pin(&[1]), "0001");
        // bytes are signed: 0xFF counts as -1
        assert_eq!(pin(&[0xFF]), "0001");
        assert_eq!(pin(&[0, 2]), "0062");
        for _ in 0..50 {
            assert_eq!(pin(&random::<32>()).len(), 4);
        }
    }

    fn pair() -> (Channel, String, Channel, String) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = l.local_addr().unwrap();
        let t = std::thread::spawn(move || client(&mut TcpStream::connect(a).unwrap()).unwrap());
        let (mut s, _) = l.accept().unwrap();
        let (sc, sp) = server(&mut s).unwrap();
        let (cc, cp) = t.join().unwrap();
        (sc, sp, cc, cp)
    }

    #[test]
    fn handshake_agrees_and_channel_works() {
        for _ in 0..20 {
            // several runs: covers coordinates with and without the sign byte
            let (mut s, sp, mut c, cp) = pair();
            assert_eq!(sp, cp);
            let f = wire::keep_alive(true);
            let sealed = c.seal(&f).unwrap();
            assert_eq!(s.open(&sealed).unwrap(), f);
            // replay: same sequence number again
            assert!(s.open(&sealed).is_err());
            // the other direction uses the other keys and its own counter
            let back = s.seal(&wire::disconnection()).unwrap();
            assert_eq!(c.open(&back).unwrap(), wire::disconnection());
            assert!(s.open(&back).is_err(), "a side can't open its own messages");
        }
    }

    #[test]
    fn tampering_is_rejected() {
        let (mut s, _, mut c, _) = pair();
        let mut sealed = c.seal(&wire::keep_alive(false)).unwrap();
        let mid = sealed.len() / 2;
        sealed[mid] ^= 1;
        assert!(s.open(&sealed).is_err());
    }

    #[test]
    fn wrong_commitment_fails() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = l.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            // a client whose ClientFinished differs from what it committed to
            let mut st = TcpStream::connect(a).unwrap();
            let commitment = wire::CipherCommitment { handshake_cipher: Some(wire::P256_SHA512), commitment: Some(vec![0; 64]) };
            let init = wire::Ukey2ClientInit { version: Some(1), random: Some(vec![1; 32]), cipher_commitments: vec![commitment], next_protocol: Some(wire::NEXT_PROTOCOL.into()) };
            write_frame(&mut st, &ukey(ukey_type::CLIENT_INIT, init.encode_to_vec())).unwrap();
            let _ = read_frame(&mut st).unwrap();
            let (_, public) = new_key().unwrap();
            let fin = ukey(ukey_type::CLIENT_FINISH, wire::Ukey2ClientFinished { public_key: Some(generic_key(&public).unwrap()) }.encode_to_vec());
            let _ = write_frame(&mut st, &fin);
        });
        let (mut s, _) = l.accept().unwrap();
        assert!(server(&mut s).is_err());
        t.join().unwrap();
    }

    /// Garbage never panics (release builds abort on panic: one bad packet must not kill Perch).
    #[test]
    fn garbage_is_an_error_not_a_panic() {
        let (mut s, ..) = pair();
        for i in 0..3000usize {
            let n = i % 300;
            let mut junk = vec![0u8; n];
            let _ = SystemRandom::new().fill(&mut junk);
            let _ = s.open(&junk);
            let _ = peer_point(&junk);
            let _ = wire::decode::<wire::OfflineFrame>(&junk);
            let _ = wire::decode::<wire::ShareFrame>(&junk);
            let _ = wire::read_frame(&mut &junk[..]);
        }
    }
}
