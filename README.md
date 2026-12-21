<div align="center">

```text
 ██████╗ ███████╗███████╗ ██████╗ ██████╗ ██████╗ ██████╗ 
██╔═══██╗██╔════╝██╔════╝██╔════╝██╔═══██╗██╔══██╗██╔══██╗
██║   ██║█████╗  █████╗  ██║     ██║   ██║██████╔╝██║  ██║
██║   ██║██╔══╝  ██╔══╝  ██║     ██║   ██║██╔══██╗██║  ██║
╚██████╔╝██║     ██║     ╚██████╗╚██████╔╝██║  ██║██████╔╝
 ╚═════╝ ╚═╝     ╚═╝      ╚═════╝ ╚═════╝ ╚═╝  ╚═╝╚═════╝ 
```

### **"NO INTERNET. NO CLOUD. JUST CONNECTION."**

An offline-first, peer-to-peer **Linux terminal communication app** written in **Rust**.  
Discover peers on the same LAN, chat with end-to-end encryption, host group rooms, transfer files safely, and hit **`F12`** to drop into **Phoenix Mode**.

![Rust](https://img.shields.io/badge/Rust-1.99%2B-orange?style=for-the-badge&logo=rust)
![Platform](https://img.shields.io/badge/Platform-Linux-informational?style=for-the-badge&logo=linux)
![Mode](https://img.shields.io/badge/Network-Offline%20LAN%20P2P-2ea44f?style=for-the-badge)
![Crypto](https://img.shields.io/badge/Security-TLS%20%2B%20E2EE-blueviolet?style=for-the-badge)
![Tests](https://img.shields.io/badge/Tests-26%20Passed-brightgreen?style=for-the-badge)
![License](https://img.shields.io/badge/License-MIT-blue?style=for-the-badge)

</div>

---

## Why Offcord?

Most chat tools break the moment the internet disappears, demand a phone number or cloud account, and funnel every message through someone else's server.

**Offcord** combines:
- **Discord-style layout** in a lightweight Ratatui TUI
- **IRC-style channels** with room invitations, passwords & key rotation
- **LAN Messenger discovery** over Wi-Fi, Ethernet, laptop hotspot, or isolated switches
- **Modern Rust cryptography** (TLS + mutual Ed25519 auth + X25519/ChaCha20-Poly1305 E2EE)
- **Zero telemetry, zero cloud, zero external runtime dependencies** (bundled SQLite + pure-Rust mDNS + `ring`)

---

## Visual Preview

### Normal Mode — Discord-inspired Terminal UI

```text
+-----------------------------------------------------------------------------+
|  OFFCORD   @Farhan   LAN CONNECTED (2)  • TLS+E2EE                 14:35:12 |
+--------------------+-------------------------------------+------------------+
| WORKSPACE          | # linux — Host-managed LAN room     | MEMBERS          |
|   • status         |                                     | ● Farhan (you)   |
|                    | 14:32 [9f31ac] Farhan: Welcome! ✓✓  | ● Alex [member]  |
| CHANNELS           | 14:33 [a412de] Alex: Zero internet  | ● Rahul [member] |
| > # linux          | 14:34 [b78201] Rahul: 🔥 on LAN     |                  |
|                    |                                     +------------------+
| DIRECT MSGS        |                                     | DROPS            |
| ● @Alex            |                                     | ↑ [c901ab]       |
| ● @Rahul           |                                     |   project.zip    |
|                    +-------------------------------------+   64% 12.4 MiB   |
| DISCOVERED         | > Type a message or /command...     |   (active)       |
+--------------------+-------------------------------------+------------------+
| 2 PEERS | LAN ONLY | ENCRYPTED | mDNS:on UDP:on | F12: Phoenix Mode         |
+-----------------------------------------------------------------------------+
```

### Phoenix Mode (`F12`) — Real Linux System Monitor

One keypress (`F12` or fallback `Ctrl+P`) clears the alternate screen and switches into a neutral system monitor reading **real metrics** from `/proc`, `/etc`, and `statvfs` — with **zero chat previews, zero peer/room names, zero Offcord branding, and uninterrupted background networking/transfers**.

```text
+-----------------------------------------------------------------------------+
|  SYSMON   thinkpad-linux   load: 0.42 0.38 0.31   up: 03h 14m 22s  14:35:15 |
+------------------------------------+----------------------------------------+
| CPU (8 cores)                      | MEMORY                                 |
| [████░░░░░░░░░░░░░░░░░] 18.4%      | RAM  [████████░░░░░░░░] 3.8 / 15.6 GiB |
| ▁▂▃▂▁▂▄▃▂▁▂▃▂▁▁▂▃▂▁▂               | SWAP [░░░░░░░░░░░░░░░░] 0 B / 4.0 GiB  |
+------------------------------------+----------------------------------------+
| NETWORK                            | STORAGE                                |
| IFACE     RX TOTAL  TX TOTAL  RATE | /      42.3%  84.1 GiB / 198.7 GiB     |
| wlan0     412 MiB   128 MiB   ...  | /home  19.8%  51.2 GiB / 258.4 GiB     |
+------------------------------------+----------------------------------------+
| SYSTEM INFORMATION                 | LOCAL SERVICES                         |
| OS:     Linux                      | systemd-journald   active              |
| Kernel: 7.2.x                      | dbus-daemon        active              |
+------------------------------------+----------------------------------------+
| STATUS: nominal | MODE: live telemetry | F10: view  F12: toggle             |
+-----------------------------------------------------------------------------+
```

> Press **`F10`** inside Phoenix Mode to cycle all 4 neutral themes: `monitor` (default), `file_manager`, `network`, and `editor`.

---

## System Architecture

Offcord strictly separates UI rendering from networking, cryptography, and storage. Phoenix Mode enforces a **compile-time privacy boundary**: its renderer only receives a `SystemMetricsSnapshot` and never has access to chat state, peer lists, or notifications.

```mermaid
flowchart LR
    subgraph UI["Terminal UI Layer"]
        Normal["Normal Mode\n(Ratatui Discord Layout)"]
        Phoenix["Phoenix Mode\n(4 Neutral Themes)"]
    end

    subgraph Core["Application Core"]
        State["AppState & Commands"]
        Notif["NotificationManager\n(Silent in Phoenix)"]
        Metrics["Real Linux Collector\n(/proc, /etc, statvfs)"]
    end

    subgraph Engines["Backend Engines (Keep Running in Phoenix)"]
        Net["NetworkManager\n(TCP/TLS + mDNS + UDP)"]
        Crypto["Security & E2EE\n(Ed25519 / X25519 / AEAD)"]
        Rooms["RoomManager\n(Host-Managed + Key Rotate)"]
        Drop["Offcord Drop\n(64 KiB Chunk Streaming)"]
        DB[("SQLite (Bundled)\nEncrypted at Rest")]
    end

    Normal --> State
    Phoenix --> Metrics
    State --> Notif
    State --> Net
    State --> Rooms
    State --> Drop
    State --> DB
    Net <--> Crypto
    Rooms <--> Crypto
```

---

## Discovery, Authentication & E2EE Flow

Discovery announcements (mDNS / UDP broadcast) are **always treated as untrusted**. Every connection must pass TLS setup **plus** mutual Ed25519 challenge-response authentication and TOFU key pinning before a single message is accepted.

```mermaid
sequenceDiagram
    participant A as Peer A (Alice)
    participant LAN as Local Network (No Internet)
    participant B as Peer B (Bob)

    A->>LAN: mDNS (_offcord._tcp.local.) + UDP :45455 Beacon
    LAN-->>B: Untrusted Discovery Hint
    A->>B: TCP :45454 + TLS Handshake (rustls/ring)
    Note over A,B: Transport encrypted; identity NOT trusted yet
    A->>B: HandshakeInit (ID, Ed25519/X25519 pubkeys, nonceA)
    B->>B: Check version, blocklist & TOFU key pin
    B-->>A: HandshakeResponse (pubkeys, nonceB, Ed25519 sig)
    A->>A: Verify sig & TOFU key pin
    A->>B: HandshakeConfirm (Ed25519 sig)
    Note over A,B: Both peers flagged Pending until /approve
    A->>B: DirectMessage (X25519 + HKDF-SHA256 + ChaCha20-Poly1305 + Sig)
    B-->>A: MessageAck (Delivered)
```

---

## Phoenix Mode Transition Flow

```mermaid
stateDiagram-v2
    [*] --> NormalMode
    NormalMode --> PhoenixMode: Press F12 / Ctrl+P / /phoenix
    PhoenixMode --> PhoenixMode: F10 (cycle monitor / file_manager / network / editor)
    PhoenixMode --> NormalMode: Press F12 / Ctrl+P / /normal

    note right of PhoenixMode
        • Clears alternate screen buffer
        • Drops queued chat notification previews
        • Renders ONLY real Linux telemetry
        • Peers, E2EE chat & file drops keep running
    end note

    note left of NormalMode
        • Restores previous conversation
        • Reloads messages received while hidden
    end note
```

---

## Offcord Drop — Secure File Transfer Flow

```mermaid
flowchart TD
    S["Sender: /file ./archive.zip or\noffcord drop ./archive.zip --connect IP"] --> H["Compute streaming SHA-256\n(never loads whole file into RAM)"]
    H --> O["Send FileOffer\n(sanitized name, size, sha256)"]
    O --> G{"Recipient approves?\n(/accept ID)"}
    G -- No --> R["FileReject"]
    G -- Yes --> C["Stream 64 KiB FileChunks\ninto .offcord.part (0644 perms)"]
    C --> P["Pause / Resume supported\nvia byte offset"]
    P --> V{"Final SHA-256\nmatches offer?"}
    V -- No --> F["Delete .offcord.part\n& report FileError"]
    V -- Yes --> M["Atomic rename to unique\nnon-overwriting filename"]
    M --> D["FileComplete\n(never auto-opened/executed)"]
```

---

## Security Matrix

| Layer | Mechanism | What It Protects |
| --- | --- | --- |
| **Transport** | `rustls` TLS (`ring` backend) | Passive LAN sniffing of TCP frames |
| **Peer Auth** | Mutual Ed25519 challenge-response + TOFU pinning | Impersonation, silent key-swap MITM, blocked peers |
| **Direct Messages** | `X25519` + `HKDF-SHA256` + `ChaCha20-Poly1305` + Ed25519 sig | True end-to-end confidentiality & authenticity |
| **Group Rooms** | Random 256-bit symmetric room key (distributed via pairwise E2EE, rotated on kick/leave) | Non-members & removed members *(room host holds key in v0.1.0)* |
| **Room Passwords** | Argon2id PHC hash | Stored on host without plaintext password |
| **Local Database** | SQLite encrypted-at-rest (`ChaCha20-Poly1305`, `0600` perms) + optional Argon2id `--passphrase` | Stored message contents & identity keys |
| **File Transfers** | Path traversal stripping, dotfile prefixing, non-overwrite rename, `0644` perms, SHA-256 | Overwrites, traversal, tampering, accidental execution |
| **DoS Guards** | `2 MiB` max frame, `64` max connections, token-bucket rate limit, ANSI control-char stripping | Floods, OOM frames, terminal escape injection |

> **Honest Security Notes**
> - TLS uses self-signed local certificates because there is no centralized CA offline; authentication is enforced at the application layer via mutual Ed25519 signatures and pinning.
> - **Phoenix Mode** is shortcut-only visual privacy against shoulder-surfing. It does **not** hide processes, files, network traffic, or terminal scrollback from OS tools.

---

## Quick Start

### Build from Source

Requires only `rustc`/`cargo` and `gcc` (SQLite is bundled, mDNS is pure Rust, TLS uses `ring` — no CMake or `libsqlite3-dev` needed):

```bash
git clone https://github.com/primeXbunny/Offcord.git
cd Offcord
cargo build --release
```

### Run

```bash
# Default launch (auto-discovers LAN peers via mDNS + UDP)
./target/release/offcord --username Farhan

# Connect manually (if multicast/mDNS is blocked by router or firewall)
./target/release/offcord --username Farhan --connect 192.168.1.105

# Launch directly into Phoenix Mode (System Monitor)
./target/release/offcord --phoenix --theme monitor

# Send a file directly via CLI (Offcord Drop)
./target/release/offcord drop ./project.zip --connect 192.168.1.105:45454

# Protect local SQLite database with an Argon2id-wrapped passphrase
./target/release/offcord --username Farhan --passphrase "your-passphrase"
```

### Test Two Computers on an Isolated LAN

```bash
# Computer A (Wi-Fi / Ethernet / hotspot — no internet required)
offcord --username Alice

# Computer B
offcord --username Bob

# If discovery is blocked, connect manually from B:
/connect <COMPUTER_A_IP>:45454

# Verify fingerprints out-of-band, then approve on both sides:
/approve Bob      # on Alice
/approve Alice    # on Bob
```

### Test Two Isolated Instances on One Machine

```bash
# Terminal 1
offcord --username Alice --port 45454 --data-dir /tmp/offcord-alice --no-discovery

# Terminal 2
offcord --username Bob --port 45464 --data-dir /tmp/offcord-bob --no-discovery --connect 127.0.0.1:45454
```

---

## Slash Commands & Shortcuts

| Shortcut / Command | Description |
| --- | --- |
| `F12` / `Ctrl+P` | Toggle **Phoenix Mode** instantly (works anywhere) |
| `F10` *(in Phoenix)* | Cycle neutral themes (`monitor` → `file_manager` → `network` → `editor`) |
| `Tab` / `Shift+Tab` | Switch channels / direct conversations |
| `PgUp` / `PgDn` | Scroll message history |
| `F1` / `F2` | Toggle Help overlay / Members & Drops panel |
| `/connect IP[:PORT]` | Manually connect to a LAN peer |
| `/approve USER` · `/block USER` | Approve or block a peer after checking fingerprint |
| `/users` · `/me` · `/ping USER` | Inspect peers, your device identity, or live RTT |
| `/msg USER TEXT` | Send encrypted direct message |
| `/create ROOM [PW]` · `/join ROOM [PW]` | Create or join a host-managed group room |
| `/invite USER` · `/kick USER` · `/leave` | Manage room membership (kick rotates room key) |
| `/file PATH` | Offer a file to the active DM peer |
| `/accept` · `/reject` · `/pause` · `/resume` · `/cancel <ID>` | Control Offcord Drop transfers |
| `/edit` · `/delete` · `/reply` · `/react <ID> ...` | Edit, delete, reply to, or react to messages |
| `/search TEXT` · `/history` | Search encrypted local SQLite history |
| `/network` | Show real interfaces, ports, mDNS/UDP state & traffic counters |
| `/settings` · `/phoenix [THEME]` · `/normal` · `/quit` | Settings, mode switching, graceful exit |

---

## Repository Map

```text
Offcord/
├── src/
│   ├── main.rs            # CLI (clap) & file-based privacy-safe logging
│   ├── lib.rs             # Crate exports
│   ├── config.rs          # TOML config, XDG paths & validation
│   ├── identity/          # Ed25519 + X25519 identity & fingerprints
│   ├── protocol/          # Versioned length-prefixed wire frames
│   ├── security/          # TLS (rustls/ring), E2EE AEAD, Argon2id, rate limiter
│   ├── storage/           # Bundled SQLite (11 tables, migrations, encrypted at rest)
│   ├── network/           # mDNS, UDP fallback, TCP/TLS manager, diagnostics
│   ├── messaging/         # Pairwise E2EE DM seal/open & signatures
│   ├── rooms/             # Host-managed group rooms & RoomStateBackend trait
│   ├── transfer/          # Offcord Drop chunked streaming & SHA-256 verification
│   ├── notifications/     # Notification queue with silent Phoenix suppression
│   ├── phoenix/           # Controller, shortcuts, privacy guard, /proc metrics, 4 themes
│   ├── ui/                # TerminalGuard, Normal TUI, strict renderer dispatcher
│   └── app/               # AppState, slash commands & Tokio runtime loop
├── tests/
│   ├── integration.rs     # Live loopback TLS + Ed25519 + E2EE DM + Drop transfer tests
│   └── phoenix_privacy.rs # Zero-leakage checks across all 4 Phoenix themes
├── docs/                  # Architecture, protocol, networking, security, phoenix, install
└── config.example.toml    # Annotated sample configuration
```

---

## Documentation

- [Architecture](docs/architecture.md)
- [Wire Protocol](docs/protocol.md)
- [Networking & Isolation](docs/networking.md)
- [Security & Threat Model](docs/security.md)
- [Phoenix Mode](docs/phoenix.md)
- [Installation & Two-Computer Testing](docs/installation.md)
- [Contributing](CONTRIBUTING.md)
- [Security Policy](SECURITY.md)

---

## Roadmap & Known Limitations (v0.1.0)

- [x] Offline P2P discovery (`mDNS` + `UDP` fallback + manual IP)
- [x] TLS transport + mutual Ed25519 authentication + TOFU pinning
- [x] Pairwise E2EE direct messaging, ACKs, edit/delete, reply, reactions, offline queue
- [x] Host-managed group rooms with Argon2id passwords & room-key rotation
- [x] Offcord Drop streaming transfers with pause/resume & SHA-256 verification
- [x] Phoenix Mode (`F12`) with real Linux metrics & 4 neutral themes
- [ ] Replicated/decentralized rooms (v0.1.0 uses a temporary room host)
- [ ] Room-level edits & typing relay
- [ ] Automatic background reconnect loop for offline approved peers
- [ ] Packaging (AUR PKGBUILD, `.deb`, `.rpm`, AppImage)
- [ ] Voice rooms, clipboard sharing, markdown rendering & syntax highlighting

---

## License

MIT License — see [LICENSE](LICENSE).

<div align="center">

**Built in Rust. Powered by your local network. Owned by nobody.**

</div>
