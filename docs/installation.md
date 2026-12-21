# Installation & Two-Computer Testing Guide

## Build Requirements

Offcord bundles SQLite and uses pure-Rust mDNS and `rustls` (`ring`), so you only need:
- Rust toolchain (`rustc` + `cargo`, stable)
- C compiler (`gcc` / `cc`)

No Docker, no cloud account, no `libsqlite3-dev`, no `libavahi-dev`, and no `cmake` required.

## Building & Installing via Cargo

```bash
cargo build --release
sudo cp target/release/offcord /usr/local/bin/offcord
```

Or install directly into `~/.cargo/bin`:

```bash
cargo install --path .
```

## Distribution Notes

Target Linux distributions: Arch Linux, Debian, Ubuntu, Fedora, and compatible distros.
Packaging targets planned for release pipelines: Cargo crate, AUR PKGBUILD, `.deb`, `.rpm`, AppImage, and GitHub Releases static/musl or glibc binaries.

## Testing Between Two Separate Linux Computers

1. Connect both Linux computers to the same LAN (Wi-Fi without client isolation, Ethernet switch, or laptop hotspot).
2. Disconnect internet access on both machines if testing offline-only operation.
3. On Computer A:
   ```bash
   offcord --username Alice
   ```
4. On Computer B:
   ```bash
   offcord --username Bob
   ```
5. Within a few seconds both peers should discover each other via mDNS (`_offcord._tcp.local.`) or UDP broadcast (`45455`). If blocked by firewall or multicast filtering, connect manually:
   ```text
   /connect <COMPUTER_A_IP>:45454
   ```
6. Both peers are automatically approved and dropped directly into `#global` chat — no `/approve` step required. (Blocked peers remain rejected, and Ed25519 key-pinning stays enforced.)
7. Start chatting right away in `#global`, switch to a DM with `Tab`, create a custom room with `/create lab` (`/invite Bob`), and test file drops with `/file ./sample.zip` (`/accept <ID>` on recipient).
8. Press `F12` on one machine to enter Phoenix Mode (`SYSMON`), send a message and continue a file transfer from the other machine, then press `F12` again to confirm uninterrupted reception and restored conversation view.

## Testing Two Isolated Instances on One Machine

```bash
# Terminal 1
offcord --username Alice --port 45454 --data-dir /tmp/offcord-alice --no-discovery

# Terminal 2
offcord --username Bob --port 45464 --data-dir /tmp/offcord-bob --no-discovery --connect 127.0.0.1:45454
```
