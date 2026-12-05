//! Quick Share wire format: the protobuf messages and the TCP framing.
//!
//! Field numbers are transcribed by hand from the .proto files Google publishes
//! in Chromium / google/nearby (Apache License 2.0), as collected by NearDrop:
//! offline_wire_formats.proto, ukey.proto, securemessage.proto, securegcm.proto,
//! device_to_device_messages.proto and wire_format.proto. Only the fields Islet
//! reads or writes are declared; prost skips the rest. Enums are plain `i32`s
//! with the constants below (same varint encoding, no derive boilerplate).

use std::io::{Read, Write};

use prost::Message;

/// Biggest frame we accept. NearDrop uses 5 MiB; file chunks are 512 KiB.
pub const MAX_FRAME: usize = 8 << 20;

/// Read one frame: 4-byte big-endian length, then that many bytes.
pub fn read_frame(r: &mut impl Read) -> std::io::Result<Vec<u8>> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "frame too large"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(buf)
}

/// Write one frame (length prefix and body in one write: one TCP segment for small frames).
pub fn write_frame(w: &mut impl Write, body: &[u8]) -> std::io::Result<()> {
    let len = u32::try_from(body.len()).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "frame too large"))?;
    let mut out = Vec::with_capacity(body.len() + 4);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(body);
    w.write_all(&out)?;
    w.flush()
}

pub fn decode<M: Message + Default>(b: &[u8]) -> std::io::Result<M> {
    M::decode(b).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

// ---------------- location.nearby.connections (offline_wire_formats.proto) ----------------

pub const V1: i32 = 1;

pub mod frame_type {
    pub const CONNECTION_REQUEST: i32 = 1;
    pub const CONNECTION_RESPONSE: i32 = 2;
    pub const PAYLOAD_TRANSFER: i32 = 3;
    pub const KEEP_ALIVE: i32 = 5;
    pub const DISCONNECTION: i32 = 6;
}

pub const MEDIUM_WIFI_LAN: i32 = 5;
pub const RESPONSE_ACCEPT: i32 = 1;
pub const OS_WINDOWS: i32 = 3;
pub const PACKET_DATA: i32 = 1;
pub const PAYLOAD_BYTES: i32 = 1;
pub const PAYLOAD_FILE: i32 = 2;
pub const LAST_CHUNK: i32 = 1;

#[derive(Clone, PartialEq, Message)]
pub struct OfflineFrame {
    #[prost(int32, optional, tag = "1")]
    pub version: Option<i32>,
    #[prost(message, optional, tag = "2")]
    pub v1: Option<V1Frame>,
}

#[derive(Clone, PartialEq, Message)]
pub struct V1Frame {
    #[prost(int32, optional, tag = "1")]
    pub r#type: Option<i32>,
    #[prost(message, optional, tag = "2")]
    pub connection_request: Option<ConnectionRequestFrame>,
    #[prost(message, optional, tag = "3")]
    pub connection_response: Option<ConnectionResponseFrame>,
    #[prost(message, optional, tag = "4")]
    pub payload_transfer: Option<PayloadTransferFrame>,
    #[prost(message, optional, tag = "6")]
    pub keep_alive: Option<KeepAliveFrame>,
    #[prost(message, optional, tag = "7")]
    pub disconnection: Option<DisconnectionFrame>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ConnectionRequestFrame {
    #[prost(string, optional, tag = "1")]
    pub endpoint_id: Option<String>,
    #[prost(string, optional, tag = "2")]
    pub endpoint_name: Option<String>,
    #[prost(int32, repeated, packed = "false", tag = "5")]
    pub mediums: Vec<i32>,
    #[prost(bytes = "vec", optional, tag = "6")]
    pub endpoint_info: Option<Vec<u8>>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ConnectionResponseFrame {
    #[prost(int32, optional, tag = "1")]
    pub status: Option<i32>,
    #[prost(int32, optional, tag = "3")]
    pub response: Option<i32>,
    #[prost(message, optional, tag = "4")]
    pub os_info: Option<OsInfo>,
}

#[derive(Clone, PartialEq, Message)]
pub struct OsInfo {
    #[prost(int32, optional, tag = "1")]
    pub r#type: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct PayloadTransferFrame {
    #[prost(int32, optional, tag = "1")]
    pub packet_type: Option<i32>,
    #[prost(message, optional, tag = "2")]
    pub payload_header: Option<PayloadHeader>,
    #[prost(message, optional, tag = "3")]
    pub payload_chunk: Option<PayloadChunk>,
}

#[derive(Clone, PartialEq, Message)]
pub struct PayloadHeader {
    #[prost(int64, optional, tag = "1")]
    pub id: Option<i64>,
    #[prost(int32, optional, tag = "2")]
    pub r#type: Option<i32>,
    #[prost(int64, optional, tag = "3")]
    pub total_size: Option<i64>,
    #[prost(bool, optional, tag = "4")]
    pub is_sensitive: Option<bool>,
}

#[derive(Clone, PartialEq, Message)]
pub struct PayloadChunk {
    #[prost(int32, optional, tag = "1")]
    pub flags: Option<i32>,
    #[prost(int64, optional, tag = "2")]
    pub offset: Option<i64>,
    #[prost(bytes = "vec", optional, tag = "3")]
    pub body: Option<Vec<u8>>,
}

#[derive(Clone, PartialEq, Message)]
pub struct KeepAliveFrame {
    #[prost(bool, optional, tag = "1")]
    pub ack: Option<bool>,
}

#[derive(Clone, PartialEq, Message)]
pub struct DisconnectionFrame {}

// ---------------- securegcm (ukey.proto) ----------------

pub mod ukey_type {
    pub const ALERT: i32 = 1;
    pub const CLIENT_INIT: i32 = 2;
    pub const SERVER_INIT: i32 = 3;
    pub const CLIENT_FINISH: i32 = 4;
}

pub const P256_SHA512: i32 = 100;
pub const NEXT_PROTOCOL: &str = "AES_256_CBC-HMAC_SHA256";

#[derive(Clone, PartialEq, Message)]
pub struct Ukey2Message {
    #[prost(int32, optional, tag = "1")]
    pub message_type: Option<i32>,
    #[prost(bytes = "vec", optional, tag = "2")]
    pub message_data: Option<Vec<u8>>,
}

#[derive(Clone, PartialEq, Message)]
pub struct Ukey2Alert {
    #[prost(int32, optional, tag = "1")]
    pub r#type: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct Ukey2ClientInit {
    #[prost(int32, optional, tag = "1")]
    pub version: Option<i32>,
    #[prost(bytes = "vec", optional, tag = "2")]
    pub random: Option<Vec<u8>>,
    #[prost(message, repeated, tag = "3")]
    pub cipher_commitments: Vec<CipherCommitment>,
    #[prost(string, optional, tag = "4")]
    pub next_protocol: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct CipherCommitment {
    #[prost(int32, optional, tag = "1")]
    pub handshake_cipher: Option<i32>,
    #[prost(bytes = "vec", optional, tag = "2")]
    pub commitment: Option<Vec<u8>>,
}

#[derive(Clone, PartialEq, Message)]
pub struct Ukey2ServerInit {
    #[prost(int32, optional, tag = "1")]
    pub version: Option<i32>,
    #[prost(bytes = "vec", optional, tag = "2")]
    pub random: Option<Vec<u8>>,
    #[prost(int32, optional, tag = "3")]
    pub handshake_cipher: Option<i32>,
    /// A serialized `GenericPublicKey`.
    #[prost(bytes = "vec", optional, tag = "4")]
    pub public_key: Option<Vec<u8>>,
}

#[derive(Clone, PartialEq, Message)]
pub struct Ukey2ClientFinished {
    /// A serialized `GenericPublicKey`.
    #[prost(bytes = "vec", optional, tag = "1")]
    pub public_key: Option<Vec<u8>>,
}

// ---------------- securemessage.proto / securegcm.proto / device_to_device_messages.proto ----------------

pub const HMAC_SHA256: i32 = 1;
pub const AES_256_CBC: i32 = 2;
pub const EC_P256: i32 = 1;
pub const DEVICE_TO_DEVICE_MESSAGE: i32 = 13;

#[derive(Clone, PartialEq, Message)]
pub struct SecureMessage {
    #[prost(bytes = "vec", required, tag = "1")]
    pub header_and_body: Vec<u8>,
    #[prost(bytes = "vec", required, tag = "2")]
    pub signature: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
pub struct Header {
    #[prost(int32, required, tag = "1")]
    pub signature_scheme: i32,
    #[prost(int32, required, tag = "2")]
    pub encryption_scheme: i32,
    #[prost(bytes = "vec", optional, tag = "5")]
    pub iv: Option<Vec<u8>>,
    #[prost(bytes = "vec", optional, tag = "6")]
    pub public_metadata: Option<Vec<u8>>,
}

#[derive(Clone, PartialEq, Message)]
pub struct HeaderAndBody {
    #[prost(message, required, tag = "1")]
    pub header: Header,
    #[prost(bytes = "vec", required, tag = "2")]
    pub body: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
pub struct GcmMetadata {
    #[prost(int32, required, tag = "1")]
    pub r#type: i32,
    #[prost(int32, optional, tag = "2")]
    pub version: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct GenericPublicKey {
    #[prost(int32, required, tag = "1")]
    pub r#type: i32,
    #[prost(message, optional, tag = "2")]
    pub ec_p256_public_key: Option<EcP256PublicKey>,
}

#[derive(Clone, PartialEq, Message)]
pub struct EcP256PublicKey {
    /// Big-endian two's complement (Java BigInteger): may carry a leading 0x00 or be short.
    #[prost(bytes = "vec", required, tag = "1")]
    pub x: Vec<u8>,
    #[prost(bytes = "vec", required, tag = "2")]
    pub y: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
pub struct DeviceToDeviceMessage {
    #[prost(bytes = "vec", optional, tag = "1")]
    pub message: Option<Vec<u8>>,
    #[prost(int32, optional, tag = "2")]
    pub sequence_number: Option<i32>,
}

// ---------------- sharing.nearby (wire_format.proto) ----------------

pub mod share_type {
    pub const INTRODUCTION: i32 = 1;
    pub const RESPONSE: i32 = 2;
    pub const PAIRED_KEY_ENCRYPTION: i32 = 3;
    pub const PAIRED_KEY_RESULT: i32 = 4;
    pub const CANCEL: i32 = 6;
}

pub mod status {
    pub const ACCEPT: i32 = 1;
    pub const REJECT: i32 = 2;
    pub const NOT_ENOUGH_SPACE: i32 = 3;
    pub const UNSUPPORTED_ATTACHMENT_TYPE: i32 = 4;
    pub const TIMED_OUT: i32 = 5;
}

pub const PAIRED_KEY_UNABLE: i32 = 3;

pub mod file_type {
    pub const UNKNOWN: i32 = 0;
    pub const IMAGE: i32 = 1;
    pub const VIDEO: i32 = 2;
    pub const AUDIO: i32 = 4;
    pub const DOCUMENT: i32 = 5;
}

pub mod text_type {
    pub const TEXT: i32 = 1;
    pub const URL: i32 = 2;
}

#[derive(Clone, PartialEq, Message)]
pub struct ShareFrame {
    #[prost(int32, optional, tag = "1")]
    pub version: Option<i32>,
    #[prost(message, optional, tag = "2")]
    pub v1: Option<ShareV1Frame>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ShareV1Frame {
    #[prost(int32, optional, tag = "1")]
    pub r#type: Option<i32>,
    #[prost(message, optional, tag = "2")]
    pub introduction: Option<IntroductionFrame>,
    #[prost(message, optional, tag = "3")]
    pub connection_response: Option<ShareResponseFrame>,
    #[prost(message, optional, tag = "4")]
    pub paired_key_encryption: Option<PairedKeyEncryptionFrame>,
    #[prost(message, optional, tag = "5")]
    pub paired_key_result: Option<PairedKeyResultFrame>,
}

#[derive(Clone, PartialEq, Message)]
pub struct IntroductionFrame {
    #[prost(message, repeated, tag = "1")]
    pub file_metadata: Vec<FileMetadata>,
    #[prost(message, repeated, tag = "2")]
    pub text_metadata: Vec<TextMetadata>,
    /// Only counted: Wi-Fi credentials and apps are declined.
    #[prost(message, repeated, tag = "4")]
    pub wifi_credentials_metadata: Vec<Empty>,
    #[prost(message, repeated, tag = "5")]
    pub app_metadata: Vec<Empty>,
}

#[derive(Clone, PartialEq, Message)]
pub struct Empty {}

#[derive(Clone, PartialEq, Message)]
pub struct FileMetadata {
    #[prost(string, optional, tag = "1")]
    pub name: Option<String>,
    #[prost(int32, optional, tag = "2")]
    pub r#type: Option<i32>,
    #[prost(int64, optional, tag = "3")]
    pub payload_id: Option<i64>,
    #[prost(int64, optional, tag = "4")]
    pub size: Option<i64>,
    #[prost(string, optional, tag = "5")]
    pub mime_type: Option<String>,
    #[prost(int64, optional, tag = "6")]
    pub id: Option<i64>,
}

#[derive(Clone, PartialEq, Message)]
pub struct TextMetadata {
    #[prost(string, optional, tag = "2")]
    pub text_title: Option<String>,
    #[prost(int32, optional, tag = "3")]
    pub r#type: Option<i32>,
    #[prost(int64, optional, tag = "4")]
    pub payload_id: Option<i64>,
    #[prost(int64, optional, tag = "5")]
    pub size: Option<i64>,
    #[prost(int64, optional, tag = "6")]
    pub id: Option<i64>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ShareResponseFrame {
    #[prost(int32, optional, tag = "1")]
    pub status: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct PairedKeyEncryptionFrame {
    #[prost(bytes = "vec", optional, tag = "1")]
    pub signed_data: Option<Vec<u8>>,
    #[prost(bytes = "vec", optional, tag = "2")]
    pub secret_id_hash: Option<Vec<u8>>,
}

#[derive(Clone, PartialEq, Message)]
pub struct PairedKeyResultFrame {
    #[prost(int32, optional, tag = "1")]
    pub status: Option<i32>,
}

// ---------------- builders ----------------

pub fn offline(t: i32, f: impl FnOnce(&mut V1Frame)) -> OfflineFrame {
    let mut v1 = V1Frame { r#type: Some(t), ..Default::default() };
    f(&mut v1);
    OfflineFrame { version: Some(V1), v1: Some(v1) }
}

pub fn share(t: i32, f: impl FnOnce(&mut ShareV1Frame)) -> ShareFrame {
    let mut v1 = ShareV1Frame { r#type: Some(t), ..Default::default() };
    f(&mut v1);
    ShareFrame { version: Some(V1), v1: Some(v1) }
}

pub fn connection_response() -> OfflineFrame {
    offline(frame_type::CONNECTION_RESPONSE, |v| {
        v.connection_response = Some(ConnectionResponseFrame { status: Some(0), response: Some(RESPONSE_ACCEPT), os_info: Some(OsInfo { r#type: Some(OS_WINDOWS) }) });
    })
}

pub fn keep_alive(ack: bool) -> OfflineFrame {
    offline(frame_type::KEEP_ALIVE, |v| v.keep_alive = Some(KeepAliveFrame { ack: Some(ack) }))
}

pub fn disconnection() -> OfflineFrame {
    offline(frame_type::DISCONNECTION, |v| v.disconnection = Some(DisconnectionFrame {}))
}

pub fn chunk(id: i64, kind: i32, total: i64, offset: i64, body: Vec<u8>, last: bool) -> OfflineFrame {
    offline(frame_type::PAYLOAD_TRANSFER, |v| {
        v.payload_transfer = Some(PayloadTransferFrame {
            packet_type: Some(PACKET_DATA),
            payload_header: Some(PayloadHeader { id: Some(id), r#type: Some(kind), total_size: Some(total), is_sensitive: Some(false) }),
            payload_chunk: Some(PayloadChunk { flags: Some(if last { LAST_CHUNK } else { 0 }), offset: Some(offset), body: Some(body) }),
        });
    })
}

pub fn frame_kind(f: &OfflineFrame) -> i32 {
    f.v1.as_ref().and_then(|v| v.r#type).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_and_cap() {
        let mut buf = Vec::new();
        write_frame(&mut buf, b"hello").unwrap();
        assert_eq!(&buf[..4], &[0, 0, 0, 5]);
        assert_eq!(read_frame(&mut &buf[..]).unwrap(), b"hello");
        // too large: refused before allocating
        let big = ((MAX_FRAME + 1) as u32).to_be_bytes();
        assert!(read_frame(&mut &big[..]).is_err());
        // truncated
        assert!(read_frame(&mut &[0u8, 0, 0, 9, 1, 2][..]).is_err());
    }

    #[test]
    fn messages_round_trip() {
        let f = chunk(-42, PAYLOAD_FILE, 1 << 40, 7, vec![1, 2, 3], true);
        let back: OfflineFrame = decode(&f.encode_to_vec()).unwrap();
        assert_eq!(back, f);
        assert_eq!(frame_kind(&back), frame_type::PAYLOAD_TRANSFER);
        let k = GenericPublicKey { r#type: EC_P256, ec_p256_public_key: Some(EcP256PublicKey { x: vec![0, 0x80], y: vec![1] }) };
        assert_eq!(decode::<GenericPublicKey>(&k.encode_to_vec()).unwrap(), k);
        let s = share(share_type::INTRODUCTION, |v| {
            v.introduction = Some(IntroductionFrame { file_metadata: vec![FileMetadata { name: Some("a.jpg".into()), size: Some(5), payload_id: Some(9), ..Default::default() }], ..Default::default() });
        });
        assert_eq!(decode::<ShareFrame>(&s.encode_to_vec()).unwrap(), s);
    }

    /// Known bytes: version 1, v1 { type 5, keep_alive { ack: true } }.
    #[test]
    fn keep_alive_bytes_match_protobuf() {
        assert_eq!(keep_alive(true).encode_to_vec(), vec![0x08, 0x01, 0x12, 0x06, 0x08, 0x05, 0x32, 0x02, 0x08, 0x01]);
    }
}
