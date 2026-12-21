# Security Policy

## Supported Versions

- `0.1.x` (active development)

## Threat Model Summary

Offcord assumes an **untrusted local area network**:

- Any device on the same Wi-Fi or Ethernet segment may spoof mDNS/UDP discovery announcements or attempt to inject malformed frames.
- Discovery packets are treated strictly as untrusted hints; connections require TLS transport setup **and** mutual Ed25519 challenge-response authentication with TOFU key pinning before application traffic is accepted.
- Direct messages use end-to-end encryption (`X25519` + `HKDF-SHA256` + `ChaCha20-Poly1305`) signed with Ed25519.
- File transfers strictly sanitize filenames against path traversal, refuse overwrites, verify SHA-256 checksums, enforce size limits, strip Unix execute permissions, and never auto-execute received files.

## Reporting a Vulnerability

Please report security issues privately by opening a security advisory on the repository instead of filing a public issue with exploit details. Include:

- Affected version and Linux environment
- Reproduction steps
- Impact assessment

## Important Disclaimers

- **Phoenix Mode** is a visual privacy feature (shoulder-surfing protection), not an anonymity or stealth tool.
- **Room host trust**: In v0.1.0, a room host holds the room symmetric key and relays messages for that room.
