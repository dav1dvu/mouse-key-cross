# mouse-key-cross

Ultra-low-latency Windows 10 mouse and keyboard sharing over Wi-Fi/LAN, written in Rust.

## Features
- **16-byte fixed binary protocol** over UDP (zero heap allocation on the hot path).
- **Win32 Low-Level Hooks** (`WH_MOUSE_LL`, `WH_KEYBOARD_LL`) on Host (Lap A) and **`SendInput`** on Client (Lap B).
- **Non-blocking cursor streaming** (`MouseMove` with sequence numbers) + **lightweight ACK retransmission** for clicks, scroll, and keystrokes.
- **LAN Auto-Discovery** via UDP broadcast (port `24801`), or direct IP via `--peer`.
- **Emergency return hotkey**: `Ctrl + Alt + F12` immediately returns control to Lap A and releases all held keys on Lap B.
- **Live RTT latency telemetry** (`p50`, `p95`, `p99`).

## Usage

### Build
```powershell
cargo build --release
```
Output binary: `target/release/mouse-key-cross.exe`

### Run on Lap B (Client - receives mouse & keyboard)
```powershell
mouse-key-cross.exe client
```

### Run on Lap A (Host - shares mouse & keyboard)
```powershell
# Auto-discover Lap B on Wi-Fi/LAN, switch at right edge (default)
mouse-key-cross.exe host

# Or specify edge and/or direct IP
mouse-key-cross.exe host --edge left --peer 192.168.1.25
```
