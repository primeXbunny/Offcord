# Phoenix Mode

Phoenix Mode is Offcord's signature screen-privacy feature. It instantaneously switches the terminal UI into a neutral **System Monitor** presentation without restarting the app, disconnecting peers, or pausing file transfers.

## Official Behavior

- **Activation shortcut**: `F12` (configurable in `[phoenix]`; fallback `Ctrl+P` for terminals that intercept `F12`).
- **Unlock shortcut**: `F12` (or fallback `Ctrl+P`).
- **Default theme**: `monitor` (System Monitor).
- **Alternate themes** (press `F10` while inside Phoenix, or `/phoenix <theme>`):
  - `monitor` — real CPU, loadavg, memory/swap, storage (`statvfs`), network (`/proc/net/dev`), OS/kernel info, local service status.
  - `file_manager` — neutral read-only directory listing.
  - `network` — live `/proc/net/dev` RX/TX counters and rates.
  - `editor` — neutral read-only text buffer template.
- **Notifications**: silently suppressed while active (any queued chat toast previews are cleared immediately on entry).
- **Backend services**: peer connections, E2EE message reception, offline queueing, room relaying, and Offcord Drop transfers continue uninterrupted.
- **Terminal clear**: clears alternate screen buffer on entry/exit (`clear_terminal_on_enter = true`).
- **No fabricated metrics**: System Monitor reads only real Linux metrics from `/proc`, `/etc`, and `statvfs`.

## Privacy Boundary & Honest Limitations

Phoenix Mode is **shortcut-only** (not password-protected) and is designed to reduce accidental visual disclosure (shoulder-surfing). It is **not** an anonymity tool and does **not**:
- hide running processes (`ps`, `htop`, `/proc`),
- conceal files or SQLite database location,
- disguise network traffic or listening ports,
- prevent screenshots, external cameras, or terminal multiplexer scrollback history.

## Configuration

```toml
[phoenix]
enabled = true
default_theme = "monitor"
activation_key = "F12"
unlock_key = "F12"
fallback_key = "Ctrl+P"
notifications = "silent"
clear_terminal_on_enter = true
show_branding = false
```
