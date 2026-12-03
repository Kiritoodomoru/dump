# Dump — Terminal Messaging & Live Telemetry App (Architecture & Roadmap)

**Dump** is a cross-platform, invite-only messaging application with a terminal-native interface and real-time per-device location telemetry, built in **Rust** with **Tauri 2** for **macOS, Windows, iOS, and Android**.

> [!IMPORTANT]
> **Core Privacy Principle (Zero-Search Network):** There is no public user directory, no username search, and no open registration. Every account activation and every peer connection requires a single-use cryptographic redeem code exchanged out-of-band.

---

## 1. System Architecture Overview

The codebase is structured as a **single Rust Cargo workspace** so wire protocols, cryptography, redeem-code validation, and geodesic math are written once and shared identically across the server and all four client platforms.

```mermaid
flowchart LR
    subgraph Clients["Clients (Tauri 2: macOS / Windows / iOS / Android)"]
        UI["Terminal UI + ASCII Radar (WebView)"]
        RustCore["Tauri Rust Core (Crypto, SQLite, WS Client)"]
        OSGeo["OS Location & Keychain APIs"]
        UI <-->|"Tauri IPC Commands & Events"| RustCore
        RustCore <--> OSGeo
    end

    subgraph Server["Rust Relay Server (Axum + Tokio)"]
        Auth["Redeem Code & Auth Service"]
        WS["WebSocket Hub (Live Chat & Location Fan-out)"]
        LocCache["In-Memory Ephemeral Location Store (DashMap)"]
        DB[("SQLite / PostgreSQL (Users, Hashed Codes, Peer Edges, Offline Queue)")]
        Auth --> DB
        WS --> DB
        WS <--> LocCache
    end

    RustCore <-->|"TLS WebSocket (E2EE Payloads)"| WS
    RustCore -->|"HTTPS REST (Redeem / Bootstrap)"| Auth
```

### Workspace Repository Layout

```text
dump/
├── Cargo.toml                  # Rust workspace root
├── crates/
│   ├── protocol/               # Shared types: WS frames, redeem code formats, E2EE envelopes
│   ├── crypto/                 # Ed25519 device identity, X25519 key agreement, ChaCha20-Poly1305
│   ├── geo/                    # Haversine distance, bearing, radar projection, fuzzy grid jitter
│   └── server/                 # Axum REST + WebSocket relay, rate limiting, SQLx persistence
└── apps/
    └── client/                 # Tauri 2 app (macOS, Windows, iOS, Android)
        ├── src-tauri/          # Rust client engine, local SQLite, keychain, GPS bridge
        └── ui/                 # Lightweight TypeScript terminal emulator & ASCII/Canvas radar
```

### Technology Choices

| Layer | Technology | Why |
| :--- | :--- | :--- |
| **Client Shell** | **Tauri 2** | Native Rust core on macOS, Windows, iOS, and Android; lightweight WebView renders crisp monospace fonts, ANSI themes, and radar graphics identically everywhere. |
| **Client UI** | **TypeScript + Vite** (custom virtualized terminal DOM + Canvas/Braille radar) | Zero heavy framework bloat, crisp 60fps live telemetry updates, easy mobile touch command bar without fighting desktop-only TUI libraries. |
| **Client Storage** | **SQLite (`rusqlite` / `sqlx`) + OS Keychain** | Offline message history stored locally; private keys stored in macOS/iOS Keychain, Android Keystore, or Windows Credential Manager. |
| **Location Bridge** | **`tauri-plugin-geolocation` + Native Extensions** | Built-in foreground GPS across mobile/desktop; extendable with native Swift/Kotlin plugins for background tracking in Phase 3. |
| **Relay Server** | **Rust (`axum`, `tokio`, `sqlx`, `dashmap`)** | Low memory footprint, high WebSocket concurrency, single static binary deployment. |

---

## 2. Redeem Code & Zero-Search Access Model

Your design combines **invite-only onboarding (auto-pairing with the inviter)** and **one-time peer pairing codes**—with zero searchability.

### Code Types & Format

Codes use **Crockford Base32** (omitting ambiguous characters `I`, `L`, `O`, `U`) with a human-readable prefix and high entropy (80 bits random + checksum):

| Code Prefix | Purpose | Single-Use? | Default TTL | Result Upon Redemption |
| :--- | :--- | :--- | :--- | :--- |
| `INV-XXXX-XXXX-XXXX` | **Onboarding + Auto-Pair** | Yes | 24 hours | Creates/activates the new user's account, binds their first device (`mac`, `iphone`, etc.), **and** automatically links them with the inviter. |
| `PAIR-XXXX-XXXX-XXXX` | **Peer-to-Peer Connect** | Yes | 15 minutes | Mutually links two already-logged-in accounts, exchanging all active device public keys and opening a direct chat + live location channel. |
| `LINK-XXXX-XXXX-XXXX` | **Multi-Device Link** | Yes | 5 minutes | Links a new device (e.g., `iphone`, `mac`, `windows`, `android`) to your **existing** Dump account so all your devices share one account identity while keeping per-device keys & location streams. |
| `ROOT-XXXX-XXXX-XXXX` | **Bootstrap Admin Code** | Yes | Configurable | Generated via server CLI on first deployment to admit the very first user(s). |

### End-to-End Redeem Flows

```mermaid
sequenceDiagram
    participant Alice as "Alice (Logged In)"
    participant Server as "Rust Relay Server"
    participant Bob as "Bob (New User)"

    Note over Alice,Bob: Flow A: Invite-Only Login + Auto-Pair
    Alice->>Server: POST /codes/invite (signed auth)
    Server-->>Alice: Plaintext INV-7K9P-M2XQ-4V8T (stores SHA-256 hash only)
    Alice-->>Bob: Sends code out-of-band (SMS / Signal / in person)
    Bob->>Bob: Generates Ed25519 + X25519 keypair locally
    Bob->>Server: POST /auth/redeem {code, callsign, pubkeys}
    Server->>Server: Verify hash, TTL, unused -> atomically burn code
    Server->>Server: Create Bob + insert mutual peer_link(Alice, Bob)
    Server-->>Bob: Session token + Alice's pubkey & initial channel
    Server-->>Alice: WS Event: peer_joined(Bob, pubkey)

    Note over Alice,Bob: Flow B: Connecting Two Existing Users (No Search)
    Alice->>Server: POST /codes/pair
    Server-->>Alice: Plaintext PAIR-3H8W-N6RT-9C2F (15 min TTL)
    Alice-->>Bob: Shares code out-of-band
    Bob->>Server: POST /peers/redeem {code}
    Server->>Server: Burn code -> insert mutual peer_link(Alice, Bob)
    Server-->>Bob: Alice's pubkey & channel ID
    Server-->>Alice: WS Event: peer_linked(Bob, pubkey)
```

### Enforcing "No User Search"
- **No lookup APIs exist:** There is no `/users/search`, `/users/:handle`, or user-enumeration endpoint.
- **Opaque internal IDs:** Users are identified internally by random UUIDv7 / public-key fingerprints, not searchable usernames. Callsigns (e.g., `ghost`, `kirito`) are display labels only—not unique global identifiers—and are only visible to mutually linked peers.
- **Anti-enumeration & rate limiting:** All failed redeem attempts return an identical generic error (`ERR_INVALID_OR_EXPIRED_CODE`) with per-IP and per-account token-bucket rate limiting and exponential backoff.

---

## 3. Terminal UX & Live Location Radar Design

The interface behaves and looks like a sleek modern terminal (`CRT green`, `amber`, or `monochrome` themes) while remaining practical on touchscreens.

### Multi-Device Identity & Visibility Rules

One Dump account can run simultaneously across multiple devices (e.g., `mac`, `iphone`, `windows`, `android`), each registered with its own `Ed25519` + `X25519` keypair via a short-lived `LINK-...` redeem code:

- **Unified Peer List (No Device Clutter):** In the main peers sidebar, contacts always appear as a single account (`@kirito`), never duplicated as separate contacts.
- **Radar / Map Inspection:** Clicking `@kirito` on the radar or telemetry pane expands their per-device breakdown (`kirito (iphone)`, `kirito (mac)`), showing each active device's independent live coordinates, distance, heading, and ping age.
- **In-Chat Context:** Inside a chat channel with `@kirito`, message metadata and the channel inspection header let you view which device sent a message (e.g., `00:04:11 @kirito [iphone]: on my way` or toggleable device tags) and which devices are currently online.

### Desktop Layout (macOS & Windows)

```text
┌─ PEERS (3 online) ───────┬─ CHANNEL: @kirito [E2EE ✓] ──────────────┬─ TELEMETRY & RADAR [R] ────┐
│ ● @kirito ↗ 1.2km  3s    │ 00:04:11 @kirito (iphone): on my way     │        N (0°)              │
│ ● @kai    ← 480m   8s    │ 00:04:19 @you (mac): copy, see u on map  │      . - - - .             │
│ ○ @mira   [GHOST]  4m    │ 00:04:25 [SYS] @kirito crossed 1.0km     │    /     ·     \    R=2km  │
│                          │                                          │   |    · + · @k |          │
│                          │                                          │    \ @a  ·     /           │
│                          │                                          │      ' - - - '             │
│                          │                                          │                            │
│                          │                                          │ INSPECT: @kirito (2 devs)  │
│                          │                                          │ ▸ kirito (iphone) [ACTIVE] │
│                          │                                          │   37.7749, -122.4194 1.2km │
│                          │                                          │ ▸ kirito (mac)             │
│                          │                                          │   37.7810, -122.4100 2.1km │
├──────────────────────────┴──────────────────────────────────────────┴────────────────────────────┤
│ you@dump:~/chat/kirito$ /link --label iphone                                                     │
└──────────────────────────────────────────────────────────────────────────────────────────────────┘
```

### Core Terminal Commands

| Command | Action |
| :--- | :--- |
| `/redeem <code>` | Redeem an `INV-...` (new account), `LINK-...` (add device to your account), or `PAIR-...` (add peer) code |
| `/invite [--ttl 24h]` | Generate a single-use onboarding + auto-pair code for a new person |
| `/pair [--ttl 15m]` | Generate a single-use contact code to link with an existing user |
| `/link [--ttl 5m]` | Generate a single-use device-link code to sign in another of your own devices (e.g., iPhone + Mac) |
| `/devices` | List or revoke devices attached to your own Dump account |
| `/chat <@callsign>` | Switch active terminal channel |
| `/radar` | Toggle the live ASCII/Braille radar pane (click any peer blip to inspect per-device locations) |
| `/loc live\|fuzzy\|ghost [@peer]` | Control this device's live location precision globally or per peer |
| `/whois <@peer>` | Inspect peer devices, key fingerprints, link timestamp, and live telemetry snapshot |
| `/revoke <@peer>` | Permanently sever a peer link and stop all location/message exchange |
| `/clear` / `/theme <name>` | Clear buffer or switch terminal palettes (`phosphor`, `amber`, `nord`, `mono`) |

### Mobile Adaptation (iOS & Android)
- Single-column responsive terminal view with a compact top tab strip: **`[PEERS]` `[CHAT]` `[RADAR]`**.
- A horizontal **quick-command bar** sits above the mobile keyboard (`/pair`, `/radar`, `/loc`, `@switch`) so users rarely need to type full slash commands on a phone keyboard.

---

## 4. Live Location Engine & Cross-Platform Strategy

### Telemetry Wire Payload (Encrypted)

Location updates are lightweight frames sent over the existing WebSocket connection and fanned out **only** to active, mutually linked peers:

```json
{
  "lat": 37.774929,
  "lon": -122.419418,
  "accuracy_m": 8.5,
  "heading_deg": 42.0,
  "speed_mps": 1.33,
  "precision": "live",
  "ts_ms": 1796313850000
}
```

### Ephemeral Server Handling
- Live location is **never written to disk or SQL**.
- The Rust server stores only the latest encrypted location blob per `(sender_id, recipient_id)` in an in-memory TTL map (`dashmap`), expiring automatically after 5 minutes without a heartbeat.

### Platform-Specific GPS & Background Reality

| Platform | Foreground Location (Phase 1–3) | Background Location (Phase 3+) | Notes |
| :--- | :--- | :--- | :--- |
| **iOS** | `tauri-plugin-geolocation` (`CoreLocation`) | Custom Swift Tauri plugin using `CLLocationManager` (`allowsBackgroundLocationUpdates = true`, significant-change + distance filter) | Requires `NSLocationAlwaysAndWhenInUseUsageDescription` and `UIBackgroundModes: location`. |
| **Android** | `tauri-plugin-geolocation` (`FusedLocationProviderClient`) | Custom Kotlin Tauri plugin running an Android **Foreground Service** (`FOREGROUND_SERVICE_LOCATION`) | Android requires a visible persistent notification while tracking in background. |
| **macOS** | `CoreLocation` via Tauri geolocation plugin | Periodic Wi-Fi location poll while app is running in tray | Graceful fallback to manual `/pin <lat> <lon>` or coarse location if Location Services are disabled. |
| **Windows** | `Windows.Devices.Geolocation` | Periodic poll while app is running in tray | Desktop PCs without GPS use Wi-Fi/OS geolocation or optional manual pin. |

### Battery & Bandwidth Optimization
- **Adaptive cadence:** Send updates every **5s** when actively viewing chat/radar and moving; throttle to **30–60s** or only on **>20m displacement** when idle/backgrounded.
- **Privacy modes:**
  - `live`: exact GPS coordinates.
  - `fuzzy`: deterministic ~1 km grid snapping + random offset computed client-side before encryption.
  - `ghost`: stops transmitting coordinates immediately and sends a `loc_paused` status signal.

---

## 5. Security & Data Model

### Cryptographic Design (Built In from Phase 1)
1. **Per-Device Passwordless Identity:** Every device generates its own **Ed25519** signing keypair and **X25519** encryption keypair locally. Private keys never leave the device.
2. **Authenticated Sessions:** Login challenges are signed with the device's Ed25519 private key to mint short-lived bearer tokens (over TLS 1.3).
3. **Multi-Device End-to-End Encryption (E2EE from Day 1):**
   - Because each device holds its own `X25519` keypair, a message or location update is encrypted client-side using **X25519 ECDH + HKDF-SHA256 + ChaCha20-Poly1305** into per-device envelopes for each of the recipient's linked devices (plus your own other linked devices for sent-message sync).
   - Building this directly into Phase 1 avoids painful schema/protocol rewrites later and guarantees the Rust relay server only ever sees opaque ciphertext—never plaintext chat or GPS coordinates.
4. **Hashed Redeem Codes:** Server stores `SHA-256(code || server_pepper)` only. Even a database leak cannot reveal active unused invite, pair, or device-link codes.

### Server Database Schema

```mermaid
erDiagram
    USERS {
        uuid id PK
        string callsign
        uuid invited_by FK
        timestamp created_at
    }
    DEVICES {
        uuid id PK
        uuid user_id FK
        string label "e.g. iphone, mac, windows"
        string platform "macos | windows | ios | android"
        bytes ed25519_pubkey
        bytes x25519_pubkey
        timestamp last_seen_at
        timestamp created_at
    }
    REDEEM_CODES {
        bytes code_hash PK
        string code_type "INV | PAIR | LINK | ROOT"
        uuid issuer_user_id FK
        uuid redeemed_by_user_id FK
        timestamp expires_at
        timestamp redeemed_at
    }
    PEER_LINKS {
        uuid user_a PK
        uuid user_b PK
        string share_mode_a "live | fuzzy | ghost"
        string share_mode_b "live | fuzzy | ghost"
        timestamp created_at
    }
    OFFLINE_QUEUE {
        uuid id PK
        uuid sender_user_id FK
        uuid sender_device_id FK
        uuid recipient_device_id FK
        bytes ciphertext
        bytes nonce
        timestamp created_at
        timestamp expires_at
    }

    USERS ||--o{ DEVICES : "owns"
    USERS ||--o{ REDEEM_CODES : "issues"
    USERS ||--o{ PEER_LINKS : "connects"
    DEVICES ||--o{ OFFLINE_QUEUE : "receives"
```

---

## 6. Phased Implementation Roadmap

### Phase 1 — Working E2EE MVP (Desktop First: macOS & Windows)
- Scaffold Cargo workspace (`crates/protocol`, `crates/crypto`, `crates/geo`, `crates/server`, `apps/client` Tauri 2 app) under `dump/`.
- Implement Day-1 `Ed25519` device auth + `X25519` / `ChaCha20-Poly1305` multi-device E2EE for both messages and live location frames.
- Implement `ROOT`, `INV` (login + auto-pair), `PAIR` (peer-to-peer), and `LINK` (multi-device) redeem codes with hashed storage, TTL, single-use atomic burning, and rate limiting.
- Build Axum WebSocket relay with real-time E2EE chat, per-device offline SQLite queue, and in-memory per-device live location fan-out.
- Build the **Dump** Terminal UI: unified peer list (`@kirito`), per-device breakdown when clicking a peer on the live ASCII/Canvas Radar or inspecting/chatting (`kirito (iphone)`, `kirito (mac)`), slash commands, and `/simloc` dev simulator for testing live radar movement.

### Phase 2 — Keychain Hardening, Privacy Controls & Verification
- Store private keys in native OS secure keychains (`keyring` / Tauri stronghold) and encrypt local message history at rest.
- Add per-peer `/loc live|fuzzy|ghost`, `/revoke`, `/devices` management, safety-number fingerprint verification (`/whois`), and Double Ratchet forward secrecy upgrade.

### Phase 3 — Mobile Targets (iOS & Android) + Native GPS
- Initialize `tauri ios` and `tauri android` targets and adapt responsive mobile layout + touch quick-command bar.
- Integrate `tauri-plugin-geolocation` for real-time foreground GPS.
- Implement custom Swift (iOS) and Kotlin (Android) Tauri plugin extensions for background location updates + push notification wakeups (APNs / FCM) for offline messages.

### Phase 4 — Production Deployment & Distribution
- Containerize `crates/server` with Docker + PostgreSQL + reverse-proxy TLS (Caddy/Nginx).
- Add automated server CLI tools (`dump-admin mint-root-code`, metrics, backup).
- Set up cross-platform signing & release pipelines (macOS notarization, Windows code signing, TestFlight/App Store, Android Play Store/APK).

---

## Finalized Decisions
- **App Name:** `Dump`
- **Multi-Device Model:** One unified account across multiple devices (`mac`, `iphone`, `windows`, `android`) linked via `LINK-...` redeem codes. Device labels are hidden in the main peer list and revealed when inspecting a peer on the radar/map or inside chat.
- **E2EE Timing:** Wired directly into Phase 1 (`Ed25519` + `X25519` + `ChaCha20-Poly1305` per-device envelopes) so the protocol, multi-device routing, and privacy guarantees are solid from day one.
