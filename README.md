<div align="center">

<a href="https://github.com/primeXbunny/Offcord">
  <img src="assets/banner.svg" alt="Offcord — No Internet. No Cloud. Just Connection." width="100%" />
</a>

<br />

<h3>An offline-first, end-to-end encrypted P2P messenger built for the Linux terminal.</h3>
<p>
  Open Offcord on two laptops on the same Wi-Fi, Ethernet, or hotspot —<br />
  peers discover each other automatically, drop straight into <b><code>#global</code></b> with <b>zero approval prompts</b>,<br />
  see live typing indicators, spin up secret-code rooms, transfer files safely, and hit <b><code>F12</code></b> for <b>Phoenix Mode</b>.
</p>

<p>
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-Edition%202021-E57324?style=for-the-badge&logo=rust&logoColor=white" alt="Rust" /></a>
  <img src="https://img.shields.io/badge/Platform-Linux-2B6CB0?style=for-the-badge&logo=linux&logoColor=white" alt="Linux" />
  <img src="https://img.shields.io/badge/Network-Offline%20LAN%20P2P-1F9D55?style=for-the-badge" alt="Offline LAN P2P" />
  <img src="https://img.shields.io/badge/Crypto-TLS%20%2B%20E2EE-7C3AED?style=for-the-badge" alt="TLS + E2EE" />
  <img src="https://img.shields.io/badge/Tests-30%20Passed-22C55E?style=for-the-badge" alt="30 Tests Passed" />
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-0EA5E9?style=for-the-badge" alt="MIT License" /></a>
</p>

<p>
  <a href="#-quick-start"><b>Quick Start</b></a> &nbsp;•&nbsp;
  <a href="#-features"><b>Features</b></a> &nbsp;•&nbsp;
  <a href="#-visual-tour"><b>Visual Tour</b></a> &nbsp;•&nbsp;
  <a href="#-architecture--flows"><b>Architecture</b></a> &nbsp;•&nbsp;
  <a href="#-security"><b>Security</b></a> &nbsp;•&nbsp;
  <a href="#-commands--shortcuts"><b>Commands</b></a> &nbsp;•&nbsp;
  <a href="#-roadmap"><b>Roadmap</b></a>
</p>

</div>

---

## ✨ Features

<table>
  <tr>
    <td width="33%" valign="top">
      <h3>🌐 Instant <code>#global</code> Chat</h3>
      Auto-joins every connected LAN peer the moment Offcord starts. <b>No <code>/approve</code>, no invites, no host SPOF</b> — every message uses pairwise X25519 + ChaCha20-Poly1305 E2EE.
    </td>
    <td width="33%" valign="top">
      <h3>⌨️ Live Typing Indicators</h3>
      Real-time <code>Alex is typing...</code> status across <b><code>#global</code></b>, direct messages, and custom rooms — throttled cleanly and automatically cleared on send or disconnect.
    </td>
    <td width="33%" valign="top">
      <h3>🔒 Secret-Code Rooms</h3>
      Run <code>/create lab</code> to enter a <b>masked secret code</b> (stored solely as an Argon2id hash). Anyone on the LAN joins with one command: <code>/room &lt;secret-code&gt;</code>.
    </td>
  </tr>
  <tr>
    <td width="33%" valign="top">
      <h3>🦅 Phoenix Mode (<code>F12</code>)</h3>
      One keypress replaces the terminal with a real Linux system monitor reading live <code>/proc</code>, <code>/etc</code>, and <code>statvfs</code> telemetry — <b>4 neutral themes</b>, zero chat leakage, uninterrupted networking.
    </td>
    <td width="33%" valign="top">
      <h3>📦 Offcord Drop</h3>
      Stream files over the LAN in 64 KiB chunks with pause/resume, path-traversal protection, non-overwriting atomic saves, and end-to-end <b>SHA-256 verification</b>.
    </td>
    <td width="33%" valign="top">
      <h3>🔄 Offline-Safe Auto-Updater</h3>
      Silently checks GitHub in the background (or on demand via <code>/update</code> &amp; <code>offcord update</code>), fast-forward pulls clean checkouts, rebuilds release binaries, and stays completely quiet offline.
    </td>
  </tr>
</table>

---

## 🖥️ Visual Tour

<table>
  <tr>
    <th width="50%">Normal Mode — Discord-inspired TUI (<code>#global</code> + Live Typing)</th>
    <th width="50%">Phoenix Mode — <code>F12</code> Real Linux System Monitor</th>
  </tr>
  <tr>
    <td>
      <a href="assets/preview-normal.svg">
        <img src="assets/preview-normal.svg" alt="Offcord Normal Mode Terminal UI" width="100%" />
      </a>
    </td>
    <td>
      <a href="assets/preview-phoenix.svg">
        <img src="assets/preview-phoenix.svg" alt="Offcord Phoenix Mode System Monitor UI" width="100%" />
      </a>
    </td>
  </tr>
  <tr>
    <td><sub>Pairwise E2EE <code>#global</code> channel, direct messages, live typing indicator, member RTTs, and chunked Offcord Drop progress bars.</sub></td>
    <td><sub>Compile-time privacy boundary: renderer only receives <code>SystemMetricsSnapshot</code>. Hit <code>F10</code> to cycle <code>monitor</code>, <code>file_manager</code>, <code>network</code>, and <code>editor</code>.</sub></td>
  </tr>
</table>

---

## ⚡ Quick Start

> **Zero external runtime dependencies.** SQLite is bundled, mDNS is pure Rust, and TLS uses `ring` — you only need `rustc`/`cargo` and `gcc`.

### 1. Build & Install

```bash
git clone https://github.com/primeXbunny/Offcord.git
cd Offcord
cargo build --release

# Optional: symlink so you can run `offcord` from anywhere
mkdir -p ~/.local/bin && ln -sf "$PWD/target/release/offcord" ~/.local/bin/offcord
```

### 2. Launch & Connect

```bash
# Default launch — auto-discovers LAN peers & opens straight into #global
./target/release/offcord --username Farhan

# Manual connect (if your router blocks multicast / mDNS)
./target/release/offcord --username Farhan --connect 192.168.1.105

# Send a file directly from the CLI (Offcord Drop)
./target/release/offcord drop ./project.zip --connect 192.168.1.105:45454

# Launch straight into Phoenix Mode
./target/release/offcord --phoenix --theme monitor

# Check for GitHub updates manually (or pass --no-update to stay 100% offline)
./target/release/offcord update
```

### 3. Test Two Isolated Instances Locally

```bash
# Terminal 1
./target/release/offcord --username Alice --port 45454 --data-dir /tmp/offcord-alice --no-discovery

# Terminal 2
./target/release/offcord --username Bob --port 45464 --data-dir /tmp/offcord-bob --no-discovery --connect 127.0.0.1:45454
```

<sub>Both terminals drop straight into <b><code>#global</code></b> and can chat immediately. Try <code>/create lab</code> on Alice (enter a secret code) and <code>/room &lt;secret-code&gt;</code> on Bob!</sub>

---

## ⚔️ Offcord vs. Cloud Chat

| Capability | Cloud Chat (Discord / Slack) | Offcord |
| :--- | :---: | :---: |
| Works with **zero internet** | ❌ | ✅ LAN / Wi-Fi / Ethernet / Hotspot |
| Account, email, or phone required | Required | **None** (local Ed25519 identity) |
| Central servers & telemetry | Always | **Zero** |
| Instant auto-joined `#global` chat | N/A | **✅ Pairwise E2EE mesh** |
| Secret-code private rooms | Link / invite | **✅ `/create` + `/room <code>`** |
| Instant system-monitor disguise | ❌ | **✅ `F12` Phoenix Mode** |
| Binary footprint & dependencies | Heavy Electron / Web | **Single Rust binary** |

---

## 🏗️ Architecture & Flows

### System Architecture

Offcord isolates UI rendering from networking, cryptography, storage, and updates. Phoenix Mode enforces a **compile-time privacy boundary** — it never touches chat state, peer lists, or notifications.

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
        Updater["GitHub Auto-Updater\n(ff-only + cargo build)"]
    end

    subgraph Engines["Backend Engines (Keep Running in Phoenix)"]
        Net["NetworkManager\n(TCP/TLS + mDNS + UDP)"]
        Crypto["Security & E2EE\n(Ed25519 / X25519 / AEAD)"]
        Rooms["#global Mesh &\nSecret-Code Rooms"]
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
    State -.-> Updater
    Net <--> Crypto
    Rooms <--> Crypto
```

### Discovery, Mutual Auth & Instant `#global` Flow

```mermaid
sequenceDiagram
    participant A as Peer A (Alice)
    participant LAN as Local Network (Offline)
    participant B as Peer B (Bob)

    A->>LAN: mDNS (_offcord._tcp.local.) + UDP :45455 Beacon
    LAN-->>B: Untrusted Discovery Hint
    A->>B: TCP :45454 + TLS Handshake (rustls/ring)
    A->>B: HandshakeInit (ID, Ed25519/X25519 pubkeys, nonceA)
    B->>B: Check version, blocklist & TOFU key pin
    B-->>A: HandshakeResponse (pubkeys, nonceB, Ed25519 sig)
    A->>B: HandshakeConfirm (Ed25519 sig)
    Note over A,B: Auto-approved into #global (blocked peers still rejected)
    A->>B: TypingIndicator (room_id: #global)
    A->>B: RoomMessage #global (X25519 + ChaCha20-Poly1305 + Sig)
```

### Secret-Code Room Flow (`/create` → `/room <code>`)

```mermaid
flowchart LR
    H["Host: /create lab"] --> P["Masked Secret-Code Prompt\n(skipped in typing & history)"]
    P --> A["Hash with Argon2id\n(never stored in plaintext)"]
    M["Member: /room &lt;code&gt;"] --> B["TLS Broadcast Join Request\nto connected LAN peers"]
    B --> V{"Only host whose\nhash matches replies"}
    V -- Match --> K["Send RoomJoinResponse\n(encrypted room key + sync)"]
    K --> J["Member auto-enters #lab"]
```

### Phoenix Mode (`F12`) & Offcord Drop Pipelines

```mermaid
stateDiagram-v2
    [*] --> NormalMode
    NormalMode --> PhoenixMode: F12 / Ctrl+P / /phoenix
    PhoenixMode --> PhoenixMode: F10 (monitor / file_manager / network / editor)
    PhoenixMode --> NormalMode: F12 / Ctrl+P / /normal

    note right of PhoenixMode
        • Clears alternate screen buffer
        • Silences toast notifications
        • Shows ONLY real Linux metrics
        • Chat, drops & updater keep running
    end note
```

```mermaid
flowchart TD
    S["/file ./archive.zip or\noffcord drop ./archive.zip --connect IP"] --> H["Streaming SHA-256"]
    H --> O["FileOffer (sanitized name, size, sha256)"]
    O --> G{"/accept ID ?"}
    G -- No --> R["FileReject"]
    G -- Yes --> C["64 KiB Chunks → .offcord.part (0644)"]
    C --> V{"SHA-256 matches?"}
    V -- No --> F["Delete .offcord.part + FileError"]
    V -- Yes --> M["Atomic non-overwrite rename ✓"]
```

---

## 🔐 Security

> [!IMPORTANT]
> **Honest Threat Model**
> - Because there is no online CA on an offline LAN, TLS uses self-signed certificates and **peer identity is enforced at the application layer** via mutual Ed25519 signatures and strict TOFU key-pinning (silent key swaps are refused).
> - New non-blocked peers are auto-approved into `#global` for frictionless LAN chat. Use `/block <USER>` to permanently block and disconnect any peer.
> - **Phoenix Mode** protects against casual shoulder-surfing only — it does not conceal processes, files, or sockets from OS-level inspection tools.

<details>
<summary><b>View Full Security Matrix</b></summary>

<br />

| Layer | Mechanism | Protection |
| :--- | :--- | :--- |
| **Transport** | `rustls` TLS (`ring` backend) | Passive LAN sniffing of TCP frames |
| **Peer Auth** | Mutual Ed25519 challenge-response + TOFU pinning | Impersonation, silent key-swap MITM, blocked peers |
| **DMs & `#global`** | `X25519` + `HKDF-SHA256` + `ChaCha20-Poly1305` + Ed25519 sig | Pairwise end-to-end confidentiality & AAD-bound authenticity |
| **Custom Rooms** | Random 256-bit room key (rotated on kick/leave) | Non-members & removed members |
| **Room Secret Codes** | Argon2id PHC hash + masked composer input | Zero plaintext secret storage; excluded from history & typing |
| **Local Database** | SQLite encrypted at rest (`ChaCha20-Poly1305`, `0600`) + optional `--passphrase` | Stored messages & identity keys |
| **File Transfers** | Path traversal strip, dotfile prefix, non-overwrite rename, `0644`, SHA-256 | Overwrites, traversal, tampering, accidental execution |
| **DoS Guards** | `2 MiB` max frame, `64` max connections, token-bucket limit, ANSI strip | Floods, OOM frames, terminal escape injection |
| **Auto-Updater** | Clean-tree check, `GIT_TERMINAL_PROMPT=0`, `--ff-only` only, captured stdio | Never clobbers local edits, never hangs offline, never corrupts TUI |

</details>

---

## ⌨️ Commands & Shortcuts

<details open>
<summary><b>Quick Reference (click to collapse)</b></summary>

<br />

| Shortcut / Command | Description |
| :--- | :--- |
| `F12` / `Ctrl+P` | Toggle **Phoenix Mode** instantly (works anywhere) |
| `F10` *(in Phoenix)* | Cycle neutral themes (`monitor` → `file_manager` → `network` → `editor`) |
| `Tab` / `Shift+Tab` | Switch `#global`, `status`, custom rooms, and DMs |
| `PgUp` / `PgDn` · `F1` · `F2` | Scroll history · Toggle Help · Toggle Members & Drops |
| `/create ROOM [CODE]` | Create a private room (prompts interactively with masked input if omitted) |
| `/room CODE` | Join a private room using its secret code |
| `/join ROOM [CODE]` · `/invite USER` · `/kick USER` · `/leave` | Manage custom rooms (kick rotates room key) |
| `/msg USER TEXT` | Send an encrypted direct message |
| `/connect IP[:PORT]` · `/disconnect USER` · `/block USER` | Manage LAN peer connections and blocklist |
| `/users` · `/me` · `/ping USER` · `/network` | Inspect peers, identity fingerprint, RTT, and interfaces |
| `/file PATH` | Offer a file to the active DM peer |
| `/accept` · `/reject` · `/pause` · `/resume` · `/cancel <ID>` | Control Offcord Drop transfers |
| `/edit` · `/delete` · `/reply` · `/react <ID> ...` | Edit, delete, reply to, or react to messages |
| `/search TEXT` · `/history` | Search encrypted local SQLite history |
| `/update` | Check GitHub and auto-update / rebuild Offcord |
| `/settings` · `/phoenix [THEME]` · `/normal` · `/quit` | Settings, mode switching, graceful exit |

</details>

---

## 🗂️ Project Layout

<details>
<summary><b>View Repository Map</b></summary>

```text
Offcord/
├── assets/
│   ├── banner.svg           # Vector hero banner
│   ├── preview-normal.svg   # Normal Mode (#global + typing) terminal mockup
│   └── preview-phoenix.svg  # Phoenix Mode (SYSMON) terminal mockup
├── src/
│   ├── main.rs              # CLI (clap), `drop` & `update` subcommands
│   ├── lib.rs               # Crate exports
│   ├── config.rs            # TOML config, XDG paths & [update] settings
│   ├── identity/            # Ed25519 + X25519 identity & fingerprints
│   ├── protocol/            # Versioned length-prefixed wire frames
│   ├── security/            # TLS (rustls/ring), E2EE AEAD, Argon2id, rate limit
│   ├── storage/             # Bundled SQLite (encrypted at rest, migrations)
│   ├── network/             # mDNS, UDP fallback, TCP/TLS manager, diagnostics
│   ├── messaging/           # Pairwise E2EE DM seal/open & signatures
│   ├── rooms/               # #global pairwise E2EE mesh & secret-code rooms
│   ├── transfer/            # Offcord Drop chunked streaming & SHA-256
│   ├── notifications/       # Toast queue with silent Phoenix suppression
│   ├── updater/             # Non-blocking GitHub ff-only + rebuild auto-updater
│   ├── phoenix/             # Controller, privacy guard, /proc metrics, 4 themes
│   ├── ui/                  # TerminalGuard, Normal TUI, strict renderer split
│   └── app/                 # AppState, slash commands & Tokio runtime loop
├── tests/
│   ├── integration.rs       # Live TLS + Ed25519 + #global + DM + Drop + blocklist
│   └── phoenix_privacy.rs   # Zero-leakage checks across all 4 Phoenix themes
├── docs/                    # Architecture, protocol, networking, security, install
└── config.example.toml      # Annotated sample configuration
```

</details>

---

## 🗺️ Roadmap

- [x] Offline P2P discovery (`mDNS` + `UDP` fallback + manual IP)
- [x] TLS transport + mutual Ed25519 authentication + TOFU pinning
- [x] Zero-approval, auto-joined **`#global`** E2EE LAN chat
- [x] Live typing indicators across `#global`, DMs & custom rooms
- [x] Secret-code private rooms with masked `/create` prompt & `/room <code>`
- [x] Offcord Drop streaming transfers with pause/resume & SHA-256 verification
- [x] Phoenix Mode (`F12`) with real Linux metrics & 4 neutral themes
- [x] Offline-safe GitHub auto-updater (`/update`, `offcord update`, background check)
- [ ] Decentralized / CRDT-replicated custom rooms (no temporary host)
- [ ] Packaging (AUR `PKGBUILD`, `.deb`, `.rpm`, AppImage)
- [ ] Voice rooms, clipboard sharing, markdown rendering & syntax highlighting

---

## 📚 Documentation

| Guide | Topics |
| :--- | :--- |
| [Architecture](docs/architecture.md) | Module boundaries & runtime lifecycle |
| [Wire Protocol](docs/protocol.md) | Framing, packet types & versioning |
| [Networking & Isolation](docs/networking.md) | mDNS, UDP fallback, hotspots & firewalls |
| [Security & Threat Model](docs/security.md) | Crypto design, key pinning & limits |
| [Phoenix Mode](docs/phoenix.md) | Privacy boundary, shortcuts & themes |
| [Installation & Testing](docs/installation.md) | Two-computer LAN setup & isolated tests |
| [Contributing](CONTRIBUTING.md) · [Security Policy](SECURITY.md) | How to contribute & report issues |

---

<div align="center">

<sub>MIT License — see <a href="LICENSE">LICENSE</a>.</sub><br /><br />
<b>Built in Rust. Powered by your local network. Owned by nobody.</b><br />
<sub>If Offcord helps you stay connected off-grid, consider leaving a ⭐!</sub>

</div>
