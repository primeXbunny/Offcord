# Security Architecture & Guarantees

## What Is Encrypted & By Whom

| Layer | Mechanism | Protection |
| --- | --- | --- |
| Transport | `rustls` TLS (`ring`) | Encrypts TCP stream against passive LAN eavesdropping |
| Peer Identity | Mutual Ed25519 challenge-response + TOFU pinning | Rejects impersonation, key-swap MITM, and blocked peers |
| Direct Messages | `X25519` DH + `HKDF-SHA256` + `ChaCha20-Poly1305` + Ed25519 signature | True end-to-end encryption & authenticity between sender and recipient |
| Group Rooms | Random 256-bit room symmetric key (`ChaCha20-Poly1305`), distributed via pairwise E2EE, rotated on member kick/leave | Encrypted against non-members and removed members (**note:** the room host holds the room key and relays messages in v0.1.0) |
| Local Storage | `ChaCha20-Poly1305` encrypted-at-rest SQLite rows & identity keys (`0600` perms) | Protects stored messages/keys; wrap with Argon2id via `--passphrase` / `OFFCORD_PASSPHRASE` for password protection |
| Room Passwords | Argon2id PHC hash | Verified on room host without storing plaintext passwords |

## TLS Note

Because Offcord operates offline without centralized Certificate Authorities, the TLS layer accepts self-signed local certificates solely to establish an encrypted pipe. **TLS alone is never treated as peer authentication or E2EE.** Authentication is enforced at the application layer via mutual Ed25519 signatures and persistent fingerprint pinning.

## File Transfer Safety

- Streaming `64 KiB` chunks — never loads whole files into memory.
- Path traversal stripping (blocks `..`, NUL bytes, absolute paths, Unix/Windows separators).
- Leading dotfiles are prefixed (`_`) to prevent silent overwrite of `.bashrc`/config files.
- Guaranteed unique destination naming (never overwrites existing files).
- Unix permissions set to `0644` (non-executable).
- Full SHA-256 checksum verification before moving `.offcord.part` to final filename.
- Files are never automatically opened or executed.
- Manual recipient approval required by default (`auto_accept = false`).

## Defensive Controls

- Bounded frame sizes (`max_frame_bytes`, default `2 MiB`).
- Max concurrent connections limit (`max_connections`, default `64`).
- Per-peer token-bucket rate limiter on non-bulk packets.
- Control character / ANSI escape stripping on text messages.
- No sensitive message contents or private keys written to logs.
