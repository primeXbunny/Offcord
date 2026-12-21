# Offcord Wire Protocol (v1)

## Framing

Every message over TCP/TLS uses a strict length-prefixed binary frame:

```text
+-------------------+-----------------------------------+
| 4-byte BE length  | UTF-8 JSON WireFrame payload      |
+-------------------+-----------------------------------+
```

- Maximum frame size defaults to `2 MiB` (`max_frame_bytes`).
- Zero-length frames and oversized frames are rejected immediately before allocating large buffers.
- Every `WireFrame` includes `"version": 1` (`PROTOCOL_VERSION`). Mismatched versions are rejected cleanly.

## Discovery

### mDNS/DNS-SD
- Service type: `_offcord._tcp.local.`
- TXT properties: `ver`, `id`, `fp`, `name`, `dev`, `port`.

### UDP Broadcast Fallback
- Default port: `45455` (configurable).
- Magic string: `"OFFCORD_DISCOVER_V1"`.
- New nodes broadcast beacons; listening peers respond directly so discovery completes quickly on isolated LANs.
- All discovery records are **untrusted** until TCP/TLS + mutual Ed25519 authentication succeeds.

## Handshake & Mutual Authentication

1. TLS handshake establishes an encrypted transport pipe.
2. Initiator sends `HandshakeInit` (`identity`, `nonce`, `ephemeral_x25519`).
3. Responder checks protocol version, blocklist, and TOFU key pin, then sends `HandshakeResponse` signed with its Ed25519 identity key over `domain || initiator_nonce || responder_nonce || responder_eph`.
4. Initiator verifies responder's signature and key pin, then sends `HandshakeConfirm` signed over `domain || responder_nonce || initiator_nonce || initiator_eph`.
5. Responder verifies initiator's signature. Duplicate connections for the same `installation_id` replace stale sessions cleanly.

## Message Families

- **Liveness**: `Ping`, `Pong`, `ProfileUpdate`, `Disconnect`
- **Direct Messaging**: `DirectMessage`, `MessageAck`, `MessageEdit`, `MessageDelete`, `MessageReaction`, `Typing`
- **Group Rooms**: `RoomInvite`, `RoomJoinRequest`, `RoomJoinResponse`, `RoomKeyRotate`, `RoomMemberSync`, `RoomLeave`, `RoomMessage`, `RoomClosed`
- **Offcord Drop**: `FileOffer`, `FileAccept`, `FileReject`, `FileChunk`, `FileAck`, `FilePause`, `FileResume`, `FileCancel`, `FileComplete`, `FileError`
