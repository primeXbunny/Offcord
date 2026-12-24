<div align="center">

<a href="https://github.com/primeXbunny/Offcord">
  <img src="assets/banner.svg" alt="Offcord — offline-first encrypted P2P messenger for the Linux terminal" width="100%" />
</a>

<br />

<h3>Offline-first, end-to-end encrypted peer-to-peer messaging for your terminal.</h3>
<p>
  Offcord discovers peers on the same local network (Wi-Fi, Ethernet, or hotspot),<br />
  enables encrypted chat without internet or accounts, and supports file transfer and a privacy-focused Phoenix decoy mode.
</p>

<p>
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-Edition%202021-E57324?style=for-the-badge&logo=rust&logoColor=white" alt="Rust" /></a>
  <img src="https://img.shields.io/badge/Platform-Linux%20%7C%20macOS%20%7C%20Windows%20%7C%20Termux-2B6CB0?style=for-the-badge&logo=linux&logoColor=white" alt="Linux, macOS, Windows, Termux" />
  <img src="https://img.shields.io/badge/Network-Offline%20LAN%20P2P-1F9D55?style=for-the-badge" alt="Offline LAN P2P" />
  <img src="https://img.shields.io/badge/Security-TLS%20%2B%20E2EE-7C3AED?style=for-the-badge" alt="TLS + E2EE" />
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-0EA5E9?style=for-the-badge" alt="MIT License" /></a>
</p>

<p>
  <a href="#quick-start"><b>Quick Start</b></a> &nbsp;•&nbsp;
  <a href="#features"><b>Features</b></a> &nbsp;•&nbsp;
  <a href="#visual-tour"><b>Visual Tour</b></a> &nbsp;•&nbsp;
  <a href="#how-it-works"><b>How It Works</b></a> &nbsp;•&nbsp;
  <a href="#security"><b>Security</b></a> &nbsp;•&nbsp;
  <a href="#commands--shortcuts"><b>Commands</b></a> &nbsp;•&nbsp;
  <a href="#documentation"><b>Documentation</b></a>
</p>

</div>

---

## Features

- **Offline LAN messaging:** Peer discovery over local networks (mDNS/UDP fallback) with no cloud dependency.
- **End-to-end encrypted chat:** Mutual identity verification (Ed25519) and encrypted payloads (X25519 + HKDF-SHA256 + ChaCha20-Poly1305).
- **Automatic `#global` channel:** Connected peers can chat immediately in a shared global channel.
- **Private secret-code rooms:** Create/join rooms with masked secret codes (`/create`, `/room <code>`); codes are Argon2id-hashed.
- **Direct messages and typing indicators:** Real-time DM/chat status updates across supported conversations, plus `@mention` autocomplete/highlighting.
- **Anonymous Mode (`Alt+A` / `Ctrl+A`):** Hides your display name in DMs, `#global`, rooms, typing indicators, reactions, and connect requests (`@Anonymous` for everyone) while TLS/Ed25519 authentication stays bound to your real installation identity.
- **Offcord Drop file transfer:** Chunked LAN transfers with pause/resume, `~`/quoted paths, empty-file support, and SHA-256 integrity verification; received files can be browsed (`F3`, `/drops`), previewed as text in the TUI (`/view`), or opened with your system viewer (`/open`).
- **Password-protected drops:** `/file <PATH> --password <PW>` (or `/file "<PATH>" <PW>`) requires the recipient to enter the password before viewing/opening the saved drop; the password is stored as an Argon2id hash.
- **Live unique usernames:** `/rename NAME` rejects names already in use and immediately updates connected friends, discovery beacons, saved contacts, and room member lists — no restart needed.
- **Phoenix Mode (`F12`):** Privacy decoy screen that shows a realistic package-installation UI (auto-running simulated `apt update` / `apt upgrade` output) while hiding chat content; `Ctrl+C` cancels the decoy queue.
- **Local-first storage:** Bundled SQLite storage with optional encryption/passphrase protection.
- **Optional updater:** Manual/background update checks with offline-safe behavior (`/update`, `offcord update`) and a clickable `↑ UPDATE` badge in the bottom-right status bar that updates automatically when clicked.

---

## Visual Tour

| Normal Mode | Phoenix Mode (`F12`) |
| --- | --- |
| ![Offcord normal mode terminal UI](assets/preview-normal.svg) | ![Offcord Phoenix mode decoy screen](assets/preview-phoenix.svg) |

*Normal mode shows the chat UI (`#global`, DMs, transfers). Phoenix mode shows a realistic package-install decoy screen while chat/network activity continues in the background.*

---

## Quick Start

### Platforms
Offcord runs on **Linux**, **macOS**, **Windows**, and **Termux on Android**:

- **Linux / macOS / Termux:** Rust toolchain + a C compiler (for the bundled SQLite).
- **Windows:** Rust with the MSVC (or GNU) toolchain; use Windows Terminal for best key/Unicode support.
- **Termux:** `pkg install rust clang` then build as below. `termux-open` (shipped with Termux) opens received files in Android apps.
- **Keys:** `Alt+A` needs Option-as-Meta on macOS (iTerm2/Terminal setting); `Ctrl+A` is an alias everywhere. On macOS, `F1`–`F12` may need the `Fn` key.
- **CI verification:** `.github/workflows/ci.yml` runs `cargo test --locked` and `cargo build --release --locked` on `ubuntu-latest`, `windows-latest`, and `macos-latest`. Termux/Android needs a real-device check for `termux-open`.

### Prerequisites
- Rust toolchain (`cargo`, `rustc`)
- A C compiler: `gcc`/`clang` (Linux, macOS, Termux) or MSVC (Windows) for the bundled SQLite build

### Build
```bash
git clone https://github.com/primeXbunny/Offcord.git
cd Offcord
cargo build --release
```

Optional (install to local bin):
```bash
mkdir -p ~/.local/bin && ln -sf "$PWD/target/release/offcord" ~/.local/bin/offcord
```

### Run
```bash
# Start Offcord (auto-discovers peers on the local network)
./target/release/offcord --username Farhan

# Manual connect (if multicast/mDNS is blocked)
./target/release/offcord --username Farhan --connect 192.168.1.105

# Start directly in Phoenix Mode
./target/release/offcord --phoenix

# Send a file via CLI (Offcord Drop)
./target/release/offcord drop ./project.zip --connect 192.168.1.105:45454

# Manual update check
./target/release/offcord update
```

### Local Two-Instance Test
```bash
# Terminal 1
./target/release/offcord --username Alice --port 45454 --data-dir /tmp/offcord-alice --no-discovery

# Terminal 2
./target/release/offcord --username Bob --port 45464 --data-dir /tmp/offcord-bob --no-discovery --connect 127.0.0.1:45454
```

Each `--data-dir` gets its own `config.toml`, so `/rename` persists per instance without modifying your global config.

---

## How It Works

1. **Discovery:** Peers discover each other on the local network (mDNS, with UDP/manual-IP fallback).
2. **Connection & identity:** Peers connect over TLS and verify identity using mutual Ed25519 signatures with TOFU key pinning.
3. **Encrypted messaging:** Direct messages and `#global` are encrypted end-to-end (X25519 + HKDF-SHA256 + ChaCha20-Poly1305) and signed.
4. **Rooms & transfers:** Private rooms use secret codes (Argon2id-hashed). File transfers are chunked and verified with SHA-256; password-protected drops gate viewing/opening with an Argon2id hash carried in `FileOffer`.
5. **Live profile updates:** `/rename` updates local config/SQLite, the handshake identity, mDNS/UDP beacons, and broadcasts `ProfileUpdate` so already-connected peers, saved contacts, and room member lists change without a restart.
6. **Phoenix Mode:** `F12` switches to a realistic package-install decoy screen while networking/transfers continue in the background. The renderer receives only metrics and decoy state — never chat, peer, or notification data.
7. **Anonymous Mode:** `Alt+A` hides your display name — outgoing DMs, `#global`, room messages, reactions, and typing indicators show `@Anonymous` to everyone, while Ed25519/TLS authentication still uses your real installation key (display-level privacy, not cryptographic unlinkability). The `anonymous` flag is bound into AEAD AAD, so mixed old/new peers may fail to decrypt anonymous-flagged messages.

## Security

**Threat model (summary)**
- Offcord is designed for local-network use without a central CA. Transport uses TLS with self-signed certificates, and peer identity is enforced at the application layer (mutual Ed25519 signatures + TOFU key pinning).
- New non-blocked peers may be auto-accepted into `#global` for low-friction LAN use. Use `/block <USER>` to block/disconnect a peer.
- Phoenix Mode is a shoulder-surfing mitigation only. It does not hide OS-level process, file, or network activity.

**Key protections**
- **Transport/auth:** `rustls` (ring) TLS, Ed25519 mutual authentication, TOFU key pinning.
- **Message confidentiality/integrity:** X25519 key agreement, HKDF-SHA256, ChaCha20-Poly1305, signed payloads/AAD.
- **Local data:** SQLite storage with at-rest encryption (and optional passphrase).
- **File transfer safety:** Path sanitization (Windows-safe), non-overwriting saves, SHA-256 verification, and optional Argon2id-gated drop viewing/opening (file bytes use the existing E2EE transfer channel; saved files are not separately content-encrypted on disk).
- **Abuse resistance:** Frame/connection/rate limits, duplicate-username rejection, and terminal-output sanitization.

---

## Commands & Shortcuts

| Shortcut / Command | Description |
| :--- | :--- |
| `F12` / `Ctrl+P` | Toggle Phoenix Mode (package-install decoy screen; auto-runs simulated update commands, `Ctrl+C` cancels) |
| `Alt+A` / `Ctrl+A` | Toggle Anonymous Mode (your name is hidden from peers) |
| `@name` | Mention a user — autocompletes from peers/room members; `↑/↓` to pick, `Tab`/`Enter` to insert |
| `Tab` / `Shift+Tab` | Switch between `#global`, status, rooms, and DMs |
| `PgUp` / `PgDn`, `F1`, `F2`, `F3` | Scroll history, help, members/transfers panel, view received files |
| `/create ROOM [CODE]` | Create a private room (small popup prompts for name & masked code if omitted) |
| `/room CODE` | Join a private room by secret code |
| `/join [ROOM] [CODE]`, `/invite USER`, `/kick USER`, `/leave` | Manage custom rooms (`/join` prompts for name & password if omitted) |
| `/deletechannel [ROOM]` | Delete a channel you host (asks for confirmation) |
| `/clear` | Clear the local message history of the current chat/room |
| `/msg USER TEXT` | Send an encrypted direct message |
| `/connect IP[:PORT]`, `/disconnect USER`, `/block USER` | Manage peer connections and blocklist |
| `/users`, `/me`, `/ping USER`, `/network` | Inspect peers, identity, latency, and interfaces |
| `/rename NAME` | Change your username (unique; advertised live to connected peers, discovery, saved contacts, and rooms) |
| `/file PATH [--password PW]` | Share a file (`~` and quoted paths supported; `--password PW`, or trailing `PW` after a quoted path, gates viewing/opening) |
| `/accept`, `/reject`, `/pause`, `/resume`, `/cancel <ID>` | Control file transfers |
| `/drops`, `/view <ID|NAME>`, `/open <ID|NAME>` | Browse received files; `/view` previews text in the TUI, `/open` previews text or opens with your system viewer (both ask for the file password first if protected) |
| `/edit`, `/delete`, `/reply`, `/react <ID> ...` | Message actions |
| `/search TEXT`, `/history` | Search local history |
| `↑ UPDATE` badge / `/update` | Bottom-right status badge appears when a new release exists; clicking it checks, installs, and auto-restarts (same path as `/update`) |
| `/settings`, `/phoenix`, `/normal`, `/quit` | Settings and mode control |

---

## Project Layout

```text
src/
├── app/          # App state, command handling, runtime loop
├── identity/     # Local identity, keys, fingerprints
├── network/      # Discovery, TCP/TLS transport, connection management
├── protocol/     # Versioned wire frames and packet types
├── security/     # TLS, AEAD, hashing/KDF, rate limiting
├── messaging/    # DM encryption/signing
├── rooms/        # #global mesh + private room logic
├── transfer/     # Offcord Drop (chunked file transfer)
├── storage/      # SQLite persistence and migrations
├── phoenix/      # Phoenix mode controller/rendering/privacy boundary
├── ui/           # TUI rendering (normal + phoenix)
└── updater/      # Update checks/build workflow
```

---

## Roadmap

- [ ] Decentralized / CRDT-replicated custom rooms (no temporary host)
- [ ] Packaging (AUR `PKGBUILD`, `.deb`, `.rpm`, AppImage)
- [ ] Voice rooms, clipboard sharing, markdown rendering, and syntax highlighting

## Documentation

- [Architecture](docs/architecture.md)
- [Wire Protocol](docs/protocol.md)
- [Networking & Isolation](docs/networking.md)
- [Security & Threat Model](docs/security.md)
- [Phoenix Mode](docs/phoenix.md)
- [Installation & Testing](docs/installation.md)
- [Contributing](CONTRIBUTING.md)
- [Security Policy](SECURITY.md)

## License

MIT. See [LICENSE](LICENSE).
