# Dump — Zero-Search E2EE Terminal Messenger & Live Radar

**Dump** is a cross-platform, invite-only messaging application built in **Rust + Tauri 2** for **macOS, Windows, iOS, and Android**, featuring:

- **Terminal-Native UX:** Monospace interface with slash commands (`/invite`, `/pair`, `/link`, `/redeem`, `/whois`, `/loc`, `/simloc`, `/radar`, `/theme`) and mobile touch quick-command bar.
- **Zero-Search Access Control:** No public directory and no username search. Accounts can only be activated via single-use `ROOT-...` or `INV-...` redeem codes, and peers connect exclusively via `INV-...` (auto-pair) or `PAIR-...` codes.
- **Multi-Device 1-Account Model:** Link multiple devices (e.g., `mac`, `iphone`, `windows`, `android`) to one account via `LINK-...` codes. The main peer list shows a clean unified `@callsign`, while clicking a peer on the live radar or opening the chat device drawer reveals per-device labels (`kirito (iphone)`, `kirito (mac)`) and independent live coordinates.
- **Day-1 End-to-End Encryption:** Every device generates an `Ed25519` + `X25519` keypair. Chat messages and live GPS telemetry are encrypted per-device with `X25519 + HKDF-SHA256 + ChaCha20-Poly1305`. Location data is kept strictly in server RAM (never written to SQLite).

---

## Quick Start (macOS / Windows)

### 1. Start the Rust Relay Server
```bash
cargo run -p dump-server
```
On first boot, `dump-server` prints a single-use bootstrap code (`ROOT-XXXX-XXXX-XXXX-XXXX`) and listens on `http://127.0.0.1:8787`.

To mint another bootstrap code anytime:
```bash
cargo run -p dump-server -- mint-root
```

### 2. Install Frontend Dependencies & Launch the Dump Client
```bash
cd apps/client
npm install
npm run tauri dev
```

### 3. Test Multi-Device & Live Radar Locally (Multiple Windows)
Launch additional isolated Dump client profiles on the same machine using `DUMP_PROFILE`:
```bash
# Terminal A — Kirito's Mac (redeem ROOT-... code)
cd apps/client && DUMP_PROFILE=kirito_mac npm run tauri dev

# Terminal B — Kirito's iPhone (run /link on Mac, redeem LINK-... here)
cd apps/client && DUMP_PROFILE=kirito_iphone npm run tauri dev

# Terminal C — Alice (run /invite on Kirito, redeem INV-... here)
cd apps/client && DUMP_PROFILE=alice npm run tauri dev
```
Click **[SIM]** (or run `/simloc`) in each window to stream simulated E2EE GPS beacons and watch live blips move on the radar. Click `@kirito` on Alice's radar to expand `kirito (mac)` and `kirito (iphone)`!

---

## Mobile Targets (iOS & Android — Tauri 2)

```bash
cd apps/client
# iOS (requires Xcode on macOS)
npx tauri ios init
npx tauri ios dev

# Android (requires Android Studio / NDK + rustup Android targets)
npx tauri android init
npx tauri android dev
```
