use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use uuid::Uuid;

use crate::identity::PeerIdentity;

/// v2 binds the TLS certificate hash to the Ed25519 handshake, negotiates an
/// ephemeral X25519 session key, and encrypts every post-handshake frame.
pub const PROTOCOL_VERSION: u16 = 2;
pub const MDNS_SERVICE_TYPE: &str = "_offcord._tcp.local.";
pub const DISCOVERY_MAGIC: &str = "OFFCORD_DISCOVER_V1";
pub const DEFAULT_MAX_FRAME_BYTES: usize = 2 * 1024 * 1024; // 2 MiB
/// Display name used when Anonymous Mode hides the real username from peers.
pub const ANONYMOUS_DISPLAY_NAME: &str = "Anonymous";

/// UDP broadcast beacon packet (untrusted until TCP TLS + mutual Ed25519 auth completes).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveryBeacon {
    pub magic: String,
    pub protocol_version: u16,
    pub installation_id: Uuid,
    pub username: String,
    pub device_name: String,
    pub tcp_port: u16,
    pub short_fingerprint: String,
    pub is_response: bool,
}

impl DiscoveryBeacon {
    pub fn new(
        installation_id: Uuid,
        username: String,
        device_name: String,
        tcp_port: u16,
        short_fingerprint: String,
        is_response: bool,
    ) -> Self {
        Self {
            magic: DISCOVERY_MAGIC.to_string(),
            protocol_version: PROTOCOL_VERSION,
            installation_id,
            username,
            device_name,
            tcp_port,
            short_fingerprint,
            is_response,
        }
    }
}

/// Top-level versioned wire message inside a length-prefixed TCP/TLS frame.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireFrame {
    pub version: u16,
    pub payload: Packet,
}

impl WireFrame {
    pub fn new(payload: Packet) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            payload,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Packet {
    // --- Mutual Ed25519 challenge-response handshake ---
    HandshakeInit {
        protocol_version: u16,
        identity: PeerIdentity,
        nonce: [u8; 32],
        /// Ephemeral X25519 public key for session context binding.
        ephemeral_x25519: [u8; 32],
    },
    HandshakeResponse {
        protocol_version: u16,
        identity: PeerIdentity,
        nonce: [u8; 32],
        ephemeral_x25519: [u8; 32],
        /// Ed25519 signature over domain || initiator_nonce || responder_nonce || responder_eph.
        signature: Vec<u8>,
    },
    HandshakeConfirm {
        /// Ed25519 signature over domain || responder_nonce || initiator_nonce || initiator_eph.
        signature: Vec<u8>,
    },
    HandshakeReject {
        reason: String,
    },

    // --- Liveness & diagnostics ---
    Ping {
        nonce: u64,
        sent_at_ms: i64,
    },
    Pong {
        nonce: u64,
        sent_at_ms: i64,
    },
    ProfileUpdate {
        username: String,
        status: String,
        description: String,
    },
    Disconnect {
        reason: String,
    },

    // --- Explicit Connection / Chat Requests ---
    ConnectRequest {
        request_id: Uuid,
        from_username: String,
        message: Option<String>,
        timestamp: DateTime<Utc>,
    },
    ConnectResponse {
        request_id: Uuid,
        accepted: bool,
        reason: Option<String>,
        timestamp: DateTime<Utc>,
    },

    // --- End-to-End Encrypted Direct Messaging ---
    DirectMessage {
        msg_id: Uuid,
        timestamp: DateTime<Utc>,
        reply_to: Option<Uuid>,
        /// ChaCha20-Poly1305 ciphertext (Base64 encoded) using X25519+HKDF shared key.
        ciphertext_b64: String,
        nonce: [u8; 12],
        /// Ed25519 signature over msg_id || sender_id || recipient_id || timestamp || nonce || ciphertext.
        signature: Vec<u8>,
        /// When true, display the sender as "Anonymous" (bound into the AEAD AAD).
        #[serde(default)]
        anonymous: bool,
    },
    MessageAck {
        msg_id: Uuid,
        status: AckStatus,
        timestamp: DateTime<Utc>,
    },
    MessageEdit {
        msg_id: Uuid,
        room_id: Option<Uuid>,
        timestamp: DateTime<Utc>,
        ciphertext_b64: String,
        nonce: [u8; 12],
        signature: Vec<u8>,
    },
    MessageDelete {
        msg_id: Uuid,
        /// Installation ID of the original message author; must equal the sender.
        author_id: Uuid,
        room_id: Option<Uuid>,
        timestamp: DateTime<Utc>,
        signature: Vec<u8>,
    },
    MessageReaction {
        msg_id: Uuid,
        room_id: Option<Uuid>,
        emoji: String,
        remove: bool,
        timestamp: DateTime<Utc>,
        #[serde(default)]
        anonymous: bool,
    },
    Typing {
        room_id: Option<Uuid>,
        is_typing: bool,
        #[serde(default)]
        anonymous: bool,
    },

    // --- Host-managed Group Rooms ---
    RoomInvite {
        room_id: Uuid,
        room_name: String,
        description: String,
        is_private: bool,
        password_required: bool,
        host_id: Uuid,
    },
    RoomJoinRequest {
        room_id: Uuid,
        room_name: String,
        password: Option<String>,
    },
    RoomJoinResponse {
        room_id: Uuid,
        accepted: bool,
        reason: Option<String>,
        room_name: Option<String>,
        description: Option<String>,
        host_id: Option<Uuid>,
        members: Vec<RoomMemberInfo>,
        /// Room symmetric key encrypted under the pairwise E2EE key for this member.
        encrypted_room_key_b64: Option<String>,
        room_key_nonce: Option<[u8; 12]>,
    },
    RoomKeyRotate {
        room_id: Uuid,
        key_epoch: u32,
        encrypted_room_key_b64: String,
        room_key_nonce: [u8; 12],
    },
    RoomMemberSync {
        room_id: Uuid,
        members: Vec<RoomMemberInfo>,
        event: String,
    },
    RoomLeave {
        room_id: Uuid,
    },
    RoomMessage {
        room_id: Uuid,
        msg_id: Uuid,
        sender_id: Uuid,
        sender_name: String,
        key_epoch: u32,
        timestamp: DateTime<Utc>,
        reply_to: Option<Uuid>,
        ciphertext_b64: String,
        nonce: [u8; 12],
        signature: Vec<u8>,
        /// When true, display the sender as "Anonymous" (bound into the AEAD AAD).
        #[serde(default)]
        anonymous: bool,
        /// Authenticated author identity attached by a relay host so recipients can
        /// verify the Ed25519 signature even when they are not directly connected to
        /// the author. Checked against the room's member fingerprint before use.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sender_identity: Option<crate::identity::PeerIdentity>,
    },
    RoomClosed {
        room_id: Uuid,
        reason: String,
    },

    // --- Offcord Drop Chunked File Transfers ---
    FileOffer {
        transfer_id: Uuid,
        file_name: String,
        file_size: u64,
        sha256: String,
        chunk_size: usize,
        resume_supported: bool,
        /// Argon2id PHC hash when the sender protected the file with a password.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        password_hash: Option<String>,
    },
    FileAccept {
        transfer_id: Uuid,
        resume_offset: u64,
    },
    FileReject {
        transfer_id: Uuid,
        reason: String,
    },
    FileChunk {
        transfer_id: Uuid,
        offset: u64,
        data_b64: String,
    },
    FileAck {
        transfer_id: Uuid,
        next_offset: u64,
    },
    FilePause {
        transfer_id: Uuid,
    },
    FileResume {
        transfer_id: Uuid,
        offset: u64,
    },
    FileCancel {
        transfer_id: Uuid,
        reason: String,
    },
    FileComplete {
        transfer_id: Uuid,
        verified_sha256: String,
    },
    FileError {
        transfer_id: Uuid,
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AckStatus {
    Delivered,
    Read,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RoomMemberInfo {
    pub peer_id: Uuid,
    pub username: String,
    pub role: String, // "host", "moderator", "member"
    pub fingerprint: String,
}

/// Encode a `WireFrame` as `[4-byte big-endian length][JSON bytes]`.
pub fn encode_frame(frame: &WireFrame, max_bytes: usize) -> Result<Vec<u8>> {
    let payload = serde_json::to_vec(frame).context("failed to serialize wire frame")?;
    if payload.len() > max_bytes {
        bail!(
            "wire frame exceeds max size ({} > {} bytes)",
            payload.len(),
            max_bytes
        );
    }
    let len = payload.len() as u32;
    let mut out = Vec::with_capacity(4 + payload.len());
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&payload);
    Ok(out)
}

/// Decode a single `WireFrame` from JSON bytes after verifying version and size.
pub fn decode_frame(bytes: &[u8], max_bytes: usize) -> Result<WireFrame> {
    if bytes.len() > max_bytes {
        bail!("incoming wire frame too large ({} bytes)", bytes.len());
    }
    let frame: WireFrame = serde_json::from_slice(bytes).context("malformed JSON in wire frame")?;
    if frame.version != PROTOCOL_VERSION {
        bail!(
            "unsupported protocol version {} (expected {})",
            frame.version,
            PROTOCOL_VERSION
        );
    }
    Ok(frame)
}

/// AEAD-protected post-handshake frame. `seq` is bound into the session AEAD AAD
/// and must increment by exactly one for every frame on a connection.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncryptedFrame {
    pub seq: u64,
    pub nonce_b64: String,
    pub ciphertext_b64: String,
}

/// Write a length-prefixed frame to an async stream.
pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    frame: &WireFrame,
    max_bytes: usize,
) -> Result<usize> {
    let buf = encode_frame(frame, max_bytes)?;
    writer.write_all(&buf).await.context("frame write failed")?;
    writer.flush().await.context("frame flush failed")?;
    Ok(buf.len())
}

/// Read the raw length-prefixed payload of one frame (before JSON/crypto decoding),
/// so rate limits and traffic counters can see real byte counts.
pub async fn read_raw_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e).context("failed to read frame length prefix"),
    }
    let frame_len = u32::from_be_bytes(len_buf) as usize;
    if frame_len == 0 {
        bail!("received empty zero-length frame");
    }
    if frame_len > max_bytes {
        bail!(
            "incoming frame length {} exceeds limit {}",
            frame_len,
            max_bytes
        );
    }
    let mut payload = vec![0u8; frame_len];
    reader
        .read_exact(&mut payload)
        .await
        .context("failed to read frame payload")?;
    Ok(Some(payload))
}

/// Read a single length-prefixed frame from an async stream, returning the frame
/// and the exact number of wire bytes consumed.
pub async fn read_frame_with_size<R: AsyncRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<(WireFrame, usize)>> {
    let Some(payload) = read_raw_frame(reader, max_bytes).await? else {
        return Ok(None);
    };
    let total = 4 + payload.len();
    let frame = decode_frame(&payload, max_bytes)?;
    Ok(Some((frame, total)))
}

/// Read a single length-prefixed frame from an async stream.
pub async fn read_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<WireFrame>> {
    Ok(read_frame_with_size(reader, max_bytes)
        .await?
        .map(|(frame, _)| frame))
}

/// Write one AEAD-encrypted post-handshake frame.
pub async fn write_encrypted_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    frame: &EncryptedFrame,
    max_bytes: usize,
) -> Result<usize> {
    let payload = serde_json::to_vec(frame).context("failed to serialize encrypted frame")?;
    if payload.len() > max_bytes {
        bail!("encrypted frame exceeds max size");
    }
    let mut buf = Vec::with_capacity(4 + payload.len());
    buf.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    buf.extend_from_slice(&payload);
    writer
        .write_all(&buf)
        .await
        .context("encrypted frame write failed")?;
    writer
        .flush()
        .await
        .context("encrypted frame flush failed")?;
    Ok(buf.len())
}

/// Read one AEAD-encrypted post-handshake frame and its exact wire byte count.
pub async fn read_encrypted_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<(EncryptedFrame, usize)>> {
    let Some(payload) = read_raw_frame(reader, max_bytes).await? else {
        return Ok(None);
    };
    let total = 4 + payload.len();
    let frame: EncryptedFrame =
        serde_json::from_slice(&payload).context("malformed encrypted frame")?;
    Ok(Some((frame, total)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    #[test]
    fn frame_roundtrip_and_size_limit() {
        let frame = WireFrame::new(Packet::Ping {
            nonce: 42,
            sent_at_ms: 123456,
        });
        let encoded = encode_frame(&frame, DEFAULT_MAX_FRAME_BYTES).unwrap();
        let decoded = decode_frame(&encoded[4..], DEFAULT_MAX_FRAME_BYTES).unwrap();
        assert_eq!(decoded.version, PROTOCOL_VERSION);
        assert!(encode_frame(&frame, 8).is_err());
    }

    #[test]
    fn reject_wrong_protocol_version() {
        let bad = WireFrame {
            version: 99,
            payload: Packet::Ping {
                nonce: 1,
                sent_at_ms: 0,
            },
        };
        let bytes = serde_json::to_vec(&bad).unwrap();
        assert!(decode_frame(&bytes, DEFAULT_MAX_FRAME_BYTES).is_err());
    }

    #[tokio::test]
    async fn async_stream_framing_partial_reads() {
        let (mut client, mut server) = duplex(64);
        let f1 = WireFrame::new(Packet::Ping {
            nonce: 7,
            sent_at_ms: 999,
        });
        let f2 = WireFrame::new(Packet::Pong {
            nonce: 7,
            sent_at_ms: 999,
        });

        let writer = tokio::spawn(async move {
            write_frame(&mut client, &f1, DEFAULT_MAX_FRAME_BYTES)
                .await
                .unwrap();
            write_frame(&mut client, &f2, DEFAULT_MAX_FRAME_BYTES)
                .await
                .unwrap();
        });

        let r1 = read_frame(&mut server, DEFAULT_MAX_FRAME_BYTES)
            .await
            .unwrap()
            .unwrap();
        let r2 = read_frame(&mut server, DEFAULT_MAX_FRAME_BYTES)
            .await
            .unwrap()
            .unwrap();
        let r3 = read_frame(&mut server, DEFAULT_MAX_FRAME_BYTES)
            .await
            .unwrap();
        writer.await.unwrap();

        assert!(matches!(r1.payload, Packet::Ping { nonce: 7, .. }));
        assert!(matches!(r2.payload, Packet::Pong { nonce: 7, .. }));
        assert!(r3.is_none());
    }
}
