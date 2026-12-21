# Offcord Architecture

## Overview

Offcord separates UI rendering, application state coordination, networking, cryptography, storage, and file transfer into focused Rust modules under `src/`:

```text
src/
├── main.rs            # CLI (clap), file logging, entrypoint
├── lib.rs             # Crate module exports
├── config.rs          # TOML config, XDG paths, validation
├── identity/          # Ed25519 + X25519 device identity & fingerprints
├── protocol/          # Versioned length-prefixed JSON wire frames
├── security/          # TLS (rustls/ring), E2EE AEAD, Argon2id, rate limiting
├── storage/           # SQLite (bundled) migrations, encrypted-at-rest DB
├── network/           # mDNS + UDP discovery, dual-stack TCP/TLS manager, diagnostics
├── messaging/         # Pairwise E2EE message seal/open & signatures
├── rooms/             # Host-managed group rooms & RoomStateBackend trait
├── transfer/          # Offcord Drop chunked streaming & SHA-256 verification
├── notifications/     # Transient notification queue with Phoenix silent mode
├── phoenix/           # Phoenix controller, shortcuts, privacy guards, real /proc metrics, 4 themes
├── ui/                # TerminalGuard (raw/alt screen), Normal TUI, strict dispatcher
└── app/               # AppState, slash commands, Tokio runtime coordinator
```

## Key Architectural Choices

1. **Zero external system dev libraries**: `rusqlite` uses `bundled` SQLite, `rustls` uses `ring` (no CMake/OpenSSL dev headers required), and `mdns-sd` is pure Rust.
2. **Async I/O**: Tokio drives TCP listeners, per-peer read/write tasks with bounded `mpsc` channels for backpressure, UDP discovery, heartbeats, and Crossterm's `EventStream`.
3. **Strict Phoenix type boundary**: `phoenix::themes::render_phoenix` only accepts `(Frame, PhoenixTheme, &SystemMetricsSnapshot)` — it has zero access to messages, peers, rooms, or notifications.
4. **Future room replication readiness**: `rooms::RoomStateBackend` defines the lookup contract so a future gossip/CRDT room engine can replace the temporary room host model without rewriting UI code.
