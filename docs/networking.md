# Networking & LAN Isolation Guide

## Default Ports

- **TCP (Messaging & File Transfer)**: `45454` (dual-stack IPv6 `[::]` with IPv4 fallback)
- **UDP (Discovery Broadcast Fallback)**: `45455`
- **mDNS/DNS-SD**: multicast UDP `5353` (`_offcord._tcp.local.`)

## Supported Environments

- Wi-Fi LAN (without internet)
- Ethernet LAN / direct crossover cable
- Linux laptop hotspot (`NetworkManager` / `hostapd`)
- Isolated lab switches

## Common Connectivity Issues

### Wi-Fi Client Isolation / AP Isolation
Many public, campus, and guest Wi-Fi routers block direct peer-to-peer traffic between wireless clients. If peers cannot discover or reach each other:
- Use a laptop hotspot, Ethernet switch, or trusted home router with client isolation disabled.

### Multicast Filtering
Some wireless networks drop mDNS (`224.0.0.251:5353`) multicast packets. Offcord automatically runs UDP broadcast fallback on port `45455`, and supports direct manual connection:

```bash
offcord --connect 192.168.1.105
# or inside the app:
/connect 192.168.1.105:45454
```

### Linux Firewalls (`ufw`, `firewalld`, `nftables`)
Allow Offcord LAN ports if a host firewall is active:

```bash
# UFW (Ubuntu/Debian)
sudo ufw allow 45454/tcp
sudo ufw allow 45455/udp
sudo ufw allow 5353/udp

# firewalld (Fedora)
sudo firewall-cmd --add-port=45454/tcp --permanent
sudo firewall-cmd --add-port=45455/udp --permanent
sudo firewall-cmd --add-service=mdns --permanent
sudo firewall-cmd --reload
```

Use `/network` inside Offcord to inspect live interfaces, listening address, mDNS/UDP state, and byte/frame counters.
