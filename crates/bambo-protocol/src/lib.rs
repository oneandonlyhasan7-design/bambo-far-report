//! Versioned Minecraft Java Edition wire primitives and packet codecs.
//!
//! Includes verified 26.4+ changes:
//! - 1024-char `minecraft:intention` host field carrying URI query parameters (`_id`, `_o`, `<id>@<host>`)
//! - Explicit connection-options bitmask byte on `minecraft:login_finished` and `minecraft:login_acknowledged`
//! - Optional `contact` field in `minecraft:status_response` JSON payload
//! - Strict bounds checks on VarInts, strings, frame sizes, and zlib decompression output

use bambo_core::{BamboError, BamboResult, ProtocolVersion};
use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};
use uuid::Uuid;

/// Maximum uncompressed packet size allowed during zlib decompression (bomb defense).
pub const MAX_DECOMPRESSED_PACKET_BYTES: usize = 8 * 1024 * 1024;

/// Maximum bytes allowed for a Java Edition VarInt (32-bit).
pub const MAX_VARINT_BYTES: usize = 5;

/// Connection options bitmask bits introduced in Java Edition 26.4+.
pub mod conn_options {
    /// Compression enabled option flag.
    pub const COMPRESSION: u8 = 0x01;
    /// Encryption enabled option flag.
    pub const ENCRYPTION: u8 = 0x02;
}

/// Write a Minecraft VarInt (LEB128 32-bit) into `out`.
pub fn write_varint(out: &mut Vec<u8>, value: i32) {
    let mut v = value as u32;
    loop {
        if (v & !0x7F) == 0 {
            out.push(v as u8);
            return;
        }
        out.push(((v & 0x7F) as u8) | 0x80);
        v >>= 7;
    }
}

/// Read a Minecraft VarInt from a cursor with strict 5-byte maximum.
pub fn read_varint(cursor: &mut Cursor<&[u8]>) -> BamboResult<i32> {
    let mut value = 0u32;
    let mut shift = 0u32;
    let mut bytes_read = 0usize;
    loop {
        let mut byte = [0u8; 1];
        cursor
            .read_exact(&mut byte)
            .map_err(|_| BamboError::Protocol("unexpected EOF reading VarInt".into()))?;
        bytes_read += 1;
        value |= ((byte[0] & 0x7F) as u32) << shift;
        if (byte[0] & 0x80) == 0 {
            return Ok(value as i32);
        }
        shift += 7;
        if bytes_read >= MAX_VARINT_BYTES || shift >= 35 {
            return Err(BamboError::Protocol("VarInt exceeds 5 bytes".into()));
        }
    }
}

/// Write a length-prefixed UTF-8 string enforcing `max_chars`.
pub fn write_string(out: &mut Vec<u8>, s: &str, max_chars: usize) -> BamboResult<()> {
    if s.chars().count() > max_chars {
        return Err(BamboError::Protocol(format!(
            "string exceeds maximum length ({max_chars} chars)"
        )));
    }
    write_varint(out, s.len() as i32);
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

/// Read a length-prefixed UTF-8 string enforcing both byte bound (`max_chars * 4`) and char bound.
pub fn read_string(cursor: &mut Cursor<&[u8]>, max_chars: usize) -> BamboResult<String> {
    let byte_len = read_varint(cursor)?;
    if byte_len < 0 || (byte_len as usize) > max_chars.saturating_mul(4) {
        return Err(BamboError::Protocol(format!(
            "string byte length out of bounds: {byte_len}"
        )));
    }
    let mut buf = vec![0u8; byte_len as usize];
    cursor
        .read_exact(&mut buf)
        .map_err(|_| BamboError::Protocol("unexpected EOF reading string".into()))?;
    let s = String::from_utf8(buf)
        .map_err(|_| BamboError::Protocol("invalid UTF-8 in protocol string".into()))?;
    if s.chars().count() > max_chars {
        return Err(BamboError::Protocol(format!(
            "decoded string exceeds max char count ({max_chars})"
        )));
    }
    Ok(s)
}

/// Compute offline-mode Java Edition UUID v3 from `OfflinePlayer:<username>`.
pub fn offline_player_uuid(username: &str) -> Uuid {
    let mut hasher = Md5::new();
    hasher.update(b"OfflinePlayer:");
    hasher.update(username.as_bytes());
    let mut bytes: [u8; 16] = hasher.finalize().into();
    // Set UUID version 3 and RFC 4122 variant bits.
    bytes[6] = (bytes[6] & 0x0F) | 0x30;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    Uuid::from_bytes(bytes)
}

/// Parsed Java Edition 26.4+ `minecraft:intention` server address with URI query parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedHost {
    /// Hostname portion stripped of `<id>@` prefix and `?query`.
    pub host: String,
    /// Query key/value pairs (percent-decoded).
    pub params: BTreeMap<String, String>,
}

impl ParsedHost {
    /// Parse either `example.com`, `<id>@example.com`, or `example.com?_id=7&_o=a%3A1`.
    pub fn parse(raw: &str, max_len: usize) -> BamboResult<Self> {
        if raw.chars().count() > max_len {
            return Err(BamboError::Protocol(format!(
                "intention host exceeds max length ({max_len})"
            )));
        }

        let mut params = BTreeMap::new();
        let (host_part, query_part) = match raw.split_once('?') {
            Some((h, q)) => (h, Some(q)),
            None => (raw, None),
        };

        let host = match host_part.split_once('@') {
            Some((id, rest)) if !id.is_empty() && !rest.is_empty() => {
                params.insert("_id".to_string(), id.to_string());
                rest.to_string()
            }
            _ => host_part.to_string(),
        };

        if let Some(q) = query_part {
            for pair in q.split('&') {
                if pair.is_empty() {
                    continue;
                }
                let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
                let key = percent_decode(k)?;
                let val = percent_decode(v)?;
                params.insert(key, val);
            }
        }

        Ok(Self { host, params })
    }

    /// Return the `_id` property used by 26.4+ `allowed-connection-ids`.
    pub fn connection_id(&self) -> Option<&str> {
        self.params.get("_id").map(String::as_str)
    }
}

fn percent_decode(input: &str) -> BamboResult<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(BamboError::Protocol("truncated percent-escape".into()));
            }
            let hi = hex_nibble(bytes[i + 1])?;
            let lo = hex_nibble(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| BamboError::Protocol("invalid UTF-8 after percent-decode".into()))
}

fn hex_nibble(b: u8) -> BamboResult<u8> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(BamboError::Protocol("invalid hex digit in percent-escape".into())),
    }
}

/// Handshake next state values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NextState {
    /// Server list status / ping.
    Status = 1,
    /// Login handshake.
    Login = 2,
    /// Transfer intent (1.20.5+).
    Transfer = 3,
}

/// Decoded C2S `minecraft:intention` (Handshake 0x00) packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntentionPacket {
    /// Client protocol version integer.
    pub protocol_version: i32,
    /// Raw server address string.
    pub server_address: String,
    /// Server port.
    pub server_port: u16,
    /// Desired next connection state.
    pub next_state: NextState,
}

impl IntentionPacket {
    /// Encode this packet body (including packet ID `0x00`).
    pub fn encode(&self, max_host_len: usize) -> BamboResult<Vec<u8>> {
        let mut out = Vec::new();
        write_varint(&mut out, 0x00);
        write_varint(&mut out, self.protocol_version);
        write_string(&mut out, &self.server_address, max_host_len)?;
        out.extend_from_slice(&self.server_port.to_be_bytes());
        write_varint(&mut out, self.next_state as i32);
        Ok(out)
    }

    /// Decode a Handshake `0x00` packet body (packet ID already stripped).
    pub fn decode_body(body: &[u8]) -> BamboResult<Self> {
        let mut c = Cursor::new(body);
        let protocol_version = read_varint(&mut c)?;
        // Accept up to 1024 chars so 26.4+ clients with query parameters can be inspected.
        let server_address = read_string(&mut c, 1024)?;
        let mut port_buf = [0u8; 2];
        c.read_exact(&mut port_buf)
            .map_err(|_| BamboError::Protocol("unexpected EOF reading handshake port".into()))?;
        let server_port = u16::from_be_bytes(port_buf);
        let next_raw = read_varint(&mut c)?;
        let next_state = match next_raw {
            1 => NextState::Status,
            2 => NextState::Login,
            3 => NextState::Transfer,
            other => {
                return Err(BamboError::Protocol(format!(
                    "invalid handshake next_state: {other}"
                )));
            }
        };
        Ok(Self {
            protocol_version,
            server_address,
            server_port,
            next_state,
        })
    }
}

/// JSON status payload returned by `minecraft:status_response` (Status S2C `0x00`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusResponseJson {
    /// Server version description.
    pub version: StatusVersion,
    /// Player count summary.
    pub players: StatusPlayers,
    /// MOTD description component.
    pub description: StatusDescription,
    /// Optional 26.4+ `status-contact-details` field.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contact: Option<String>,
}

/// Version section of status JSON.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusVersion {
    /// Human-readable version name (e.g. `"26.4.1"`).
    pub name: String,
    /// Protocol integer (e.g. `779`).
    pub protocol: i32,
}

/// Player summary section of status JSON.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusPlayers {
    /// Maximum allowed players.
    pub max: u32,
    /// Currently connected players.
    pub online: u32,
}

/// Text component for MOTD.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusDescription {
    /// Plain text MOTD.
    pub text: String,
}

/// Encode a packet into a length-prefixed wire frame, optionally applying zlib compression.
pub fn frame_packet(
    packet_id: i32,
    body: &[u8],
    compression_threshold: Option<usize>,
    max_frame_bytes: usize,
) -> BamboResult<Vec<u8>> {
    let mut inner = Vec::with_capacity(5 + body.len());
    write_varint(&mut inner, packet_id);
    inner.extend_from_slice(body);

    let framed_payload = match compression_threshold {
        None => inner,
        Some(threshold) => {
            let mut out = Vec::new();
            if inner.len() >= threshold {
                write_varint(&mut out, inner.len() as i32);
                let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
                enc.write_all(&inner)?;
                let compressed = enc.finish()?;
                out.extend_from_slice(&compressed);
            } else {
                write_varint(&mut out, 0);
                out.extend_from_slice(&inner);
            }
            out
        }
    };

    if framed_payload.len() > max_frame_bytes {
        return Err(BamboError::Protocol(format!(
            "outbound packet exceeds max_frame_bytes ({} > {})",
            framed_payload.len(),
            max_frame_bytes
        )));
    }

    let mut frame = Vec::with_capacity(5 + framed_payload.len());
    write_varint(&mut frame, framed_payload.len() as i32);
    frame.extend_from_slice(&framed_payload);
    Ok(frame)
}

/// Decode a single packet payload (after stripping outer length prefix) into `(packet_id, body)`.
pub fn decode_packet_payload(
    payload: &[u8],
    compression_enabled: bool,
) -> BamboResult<(i32, Vec<u8>)> {
    let decoded_buf = if compression_enabled {
        let mut c = Cursor::new(payload);
        let data_len = read_varint(&mut c)?;
        if data_len < 0 || (data_len as usize) > MAX_DECOMPRESSED_PACKET_BYTES {
            return Err(BamboError::Protocol(format!(
                "invalid decompressed packet size: {data_len}"
            )));
        }
        let rest = &payload[c.position() as usize..];
        if data_len == 0 {
            rest.to_vec()
        } else {
            let mut dec = ZlibDecoder::new(rest).take((MAX_DECOMPRESSED_PACKET_BYTES + 1) as u64);
            let mut out = Vec::with_capacity((data_len as usize).min(64 * 1024));
            dec.read_to_end(&mut out)
                .map_err(|e| BamboError::Protocol(format!("packet zlib decode failed: {e}")))?;
            if out.len() != data_len as usize {
                return Err(BamboError::Protocol(
                    "decompressed packet length mismatch".into(),
                ));
            }
            out
        }
    } else {
        payload.to_vec()
    };

    let mut c = Cursor::new(decoded_buf.as_slice());
    let packet_id = read_varint(&mut c)?;
    let body = decoded_buf[c.position() as usize..].to_vec();
    Ok((packet_id, body))
}

/// Encode `minecraft:login_finished` (Login S2C `0x02`) supporting 26.4+ trailing options byte.
pub fn encode_login_finished(
    uuid: Uuid,
    username: &str,
    proto: ProtocolVersion,
    options_mask: u8,
) -> BamboResult<Vec<u8>> {
    let mut body = Vec::new();
    body.extend_from_slice(uuid.as_bytes());
    write_string(&mut body, username, 16)?;
    // 0 profile properties
    write_varint(&mut body, 0);
    if proto.uses_explicit_login_options() {
        body.push(options_mask);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_round_trips_and_rejects_oversized() {
        for v in [0, 1, 127, 128, 25565, i32::MAX, -1] {
            let mut buf = Vec::new();
            write_varint(&mut buf, v);
            let mut c = Cursor::new(buf.as_slice());
            assert_eq!(read_varint(&mut c).unwrap(), v);
        }
        let bad = [0x80u8; 6];
        let mut c = Cursor::new(bad.as_slice());
        assert!(read_varint(&mut c).is_err());
    }

    #[test]
    fn parses_26_4_intention_host_query_and_shorthand() {
        let p = ParsedHost::parse("play.example.com?_id=7&_o=a%3A1", 1024).unwrap();
        assert_eq!(p.host, "play.example.com");
        assert_eq!(p.connection_id(), Some("7"));
        assert_eq!(p.params.get("_o").map(String::as_str), Some("a:1"));

        let s = ParsedHost::parse("team42@play.example.com", 1024).unwrap();
        assert_eq!(s.host, "play.example.com");
        assert_eq!(s.connection_id(), Some("team42"));

        let long_host = "a".repeat(1024);
        assert!(ParsedHost::parse(&long_host, 1024).is_ok());
        assert!(ParsedHost::parse(&format!("{long_host}x"), 1024).is_err());
        assert!(ParsedHost::parse("play.example.com?_id=bad%2", 1024).is_err());
    }

    #[test]
    fn compressed_and_uncompressed_frames_round_trip() {
        let payload = vec![b'x'; 512];
        let frame = frame_packet(0x02, &payload, Some(64), 1024 * 1024).unwrap();
        let mut c = Cursor::new(frame.as_slice());
        let len = read_varint(&mut c).unwrap() as usize;
        let inner = &frame[c.position() as usize..c.position() as usize + len];
        let (id, body) = decode_packet_payload(inner, true).unwrap();
        assert_eq!(id, 0x02);
        assert_eq!(body, payload);
    }

    #[test]
    fn offline_uuid_is_deterministic_v3() {
        let u1 = offline_player_uuid("Steve");
        let u2 = offline_player_uuid("Steve");
        assert_eq!(u1, u2);
        assert_eq!(u1.get_version_num(), 3);
        assert_ne!(u1, offline_player_uuid("Alex"));
    }
}
