# MyLamp — ESP32-C3 Smart Lamp in Pure-Rust `#![no_std]` + Embassy

An end-to-end smart desk lamp powered by an **ESP32-C3 (RISC-V)** running **pure-Rust `#![no_std]` firmware (`esp-hal` + `embassy`)**, paired with a **116 KB Svelte 5 PWA**, a zero-dependency **AP Setup Portal**, and a **Cloudflare Worker** for zero-config LAN auto-discovery and prayer times.

Originally prototyped in C with **ESP-IDF v6.1.1** (`old_framework/`), the firmware was rewritten in **Rust + Embassy** (`firmware/rust/`) — resulting in a **17% smaller flash binary with 5× more features**, **60× less build configuration**, **25 kHz flicker-free PWM**, a **custom zero-heap RFC 8446 TLS 1.3 server**, and drastically faster AI-assisted development cycles.

---

## System Architecture

![MyLamp End-to-End IoT Architecture](docs/linkedin/01-mylamp-architecture.png)

### Components

| Component | Stack | Purpose |
| :--- | :--- | :--- |
| **`firmware/rust/`** | Rust `#![no_std]`, `esp-hal 1.3`, `esp-rtos`, `embassy-net` | Production ESP32-C3 firmware: 25 kHz dual-channel PWM, pure-Rust zero-heap TLS 1.3 (`HTTP/80` + `HTTPS/443`), mDNS (`mylamp.local`), incremental NTP, dual-sector CRC32 flash storage, A/B OTA, SSD1306 OLED, capacitive touch, daily schedules, and Fajr sunrise alarm. |
| **`pwa/`** | Svelte 5, Vite | Standalone 116 KB Progressive Web App for real-time brightness/warmth control, 12-window daily schedules, Fajr alarm, and OTA updates. |
| **`setup/`** | Vanilla HTML/CSS/JS | Zero-dependency single-page Wi-Fi provisioning portal served directly from flash in AP mode (`192.168.4.1`). |
| **`worker/`** | Cloudflare Workers | Edge bridge (`mylamp.omd0.dev`) providing `/api/beacon` & `/api/discover` for zero-config LAN IP discovery, plus `/api/athan/*` same-origin prayer times proxy. |
| **`old_framework/`** | C, ESP-IDF v6.1.1, FreeRTOS | Legacy C implementation kept for hardware reference and benchmark comparison. |

---

## Rust (Embassy) vs. ESP-IDF (C) Benchmarks

![Rust Embassy vs ESP-IDF Benchmarks](docs/linkedin/02-rust-vs-espidf-performance.png)

| Metric | Rust (`esp-hal` + Embassy) | ESP-IDF v6.1.1 (C) | Delta |
| :--- | :--- | :--- | :--- |
| **Flash Binary Size** | **797 KB** *(TLS 1.3 + OLED + Touch + Schedules + Fajr + OTA)* | 964 KB *(Basic HTTP-only control)* | **17% smaller** with **5× more features** |
| **Release ELF Artifact** | **2.2 MB** (`lto = "fat"`, `codegen-units = 1`) | 11.0 MB | **5× smaller** |
| **Build Configuration** | **58 lines** (`Cargo.toml`) | 3,503 lines (`sdkconfig` + `CMakeLists.txt`) | **60× simpler** |
| **PWM Frequency** | **25 kHz** (10-bit, silent & flicker-free) | 5 kHz | **5× higher** |
| **Concurrency Model** | Embassy Async (zero per-task stack overhead) | FreeRTOS task stacks | Lower RAM footprint |
| **HTTPS / TLS** | Custom zero-heap pure-Rust **RFC 8446 TLS 1.3** | HTTP-only / heavy mbedTLS | Zero heap allocations |
| **Safety & Testing** | `deny(unwrap_used)`, overflow checks, instant host `cargo test` | Manual C memory, flash-to-device testing | Compile-time guarantees |

---

## Why Rust + Embassy Supercharges AI-Assisted Development

![Why Rust + Embassy Saves AI Tokens & Cuts Dev Time](docs/linkedin/03-rust-ai-dev-token-savings.png)

1. **60× Less Context Noise:** A 58-line `Cargo.toml` and small, self-contained modules (`oled.rs`, `touch.rs`, `schedule.rs`, `record.rs`) keep LLM context windows clean instead of feeding thousands of lines of `sdkconfig`, Kconfig, and C header trees.
2. **Compiler as Free QA:** The borrow checker, `clippy -D warnings`, and `deny(unwrap_used)` catch memory, concurrency, and overflow bugs in a single compile pass — avoiding token-heavy debug loops over FreeRTOS stack overflows or CMake errors.
3. **Instant Host Verification:** Hardware-independent core logic (`lib.rs`, `schedule.rs`, `settings.rs`, `touch.rs`, `tls13.rs`) runs `cargo test` on the host in milliseconds without flashing hardware.

---

## Hardware Pinout (ESP32-C3)

| Peripheral | GPIO | Notes |
| :--- | :--- | :--- |
| **Cool White (CW) LED PWM** | `GPIO0` | 25 kHz, 10-bit LEDC Channel 0 |
| **Warm White (WW) LED PWM** | `GPIO1` | 25 kHz, 10-bit LEDC Channel 1 |
| **0.42" 72×40 SSD1306 OLED** | `GPIO5` (SDA), `GPIO6` (SCL) | I2C address `0x3C`, custom zero-dependency driver |
| **Capacitive Touch (TTP223)** | `GPIO7` | Active-HIGH tap/hold override & Fajr alarm dismiss |
| **USB Serial / JTAG** | `GPIO18`, `GPIO19` | Flashing, monitoring, and ASCII CLI (`S1`, `T1`, `W1`) |

> See [`AGENT.md`](AGENT.md) for detailed board-modification and electrical safety notes before energizing PWM outputs.

---

## Quick Start

### 1. Generate Local TLS 1.3 Certificates

Private keys and certificates are excluded from version control (`/keys/`). Generate a local Root CA and ESP32-C3 leaf certificate before building:

```sh
./tools/gen-tls-certs.sh 192.168.1.234
```

### 2. Run Host Unit Tests & Build Rust Firmware

```sh
cd firmware/rust

# Run hardware-independent unit tests on host (ms)
cargo test --locked --lib --target "$(rustc -vV | sed -n 's/^host: //p')"

# Build release firmware for ESP32-C3 (RISC-V)
cargo build --release --locked
```

### 3. Build & Package the Svelte PWA

```sh
npm --prefix pwa ci
make -C pwa package
```

To embed the packaged UI into the Rust firmware:

```sh
cd firmware/rust
export MYLAMP_UI="$PWD/../../pwa/dist/mylamp-ui.tar"
cargo build --release --locked --features web
```

### 4. Cloudflare Worker (Optional Edge Discovery & Athan Proxy)

```sh
cd worker
npm ci
npm run dev
```

---

## Repository Structure

```text
mylamp/
├── firmware/rust/       # Pure-Rust #![no_std] + Embassy ESP32-C3 firmware
│   ├── src/
│   │   ├── main.rs      # Hardware init, PWM loop, OLED, touch & USB CLI
│   │   ├── net.rs       # Wi-Fi (AP/STA), HTTP/HTTPS server, mDNS, NTP, OTA
│   │   ├── tls13.rs     # Zero-heap pure-Rust RFC 8446 TLS 1.3 engine
│   │   ├── tls.rs       # Async TCP wrapper for TLS 1.3
│   │   ├── oled.rs      # Zero-dependency SSD1306 72×40 I2C driver
│   │   ├── touch.rs     # Capacitive touch state machine
│   │   ├── schedule.rs  # Daily 12-window schedule & overnight wrap math
│   │   ├── settings.rs  # Compact flash settings payload
│   │   ├── record.rs    # Dual-sector alternating CRC32 snapshot logic
│   │   └── storage.rs   # Flash persistence & OTA confirmation
│   └── Cargo.toml       # 58-line workspace & strict clippy lints
├── pwa/                 # Svelte 5 + Vite Progressive Web App
├── setup/               # Zero-dependency AP Wi-Fi setup page
├── worker/              # Cloudflare Worker (LAN beacon + Athan proxy)
├── old_framework/       # Legacy ESP-IDF v6.1.1 C firmware
├── tools/               # TLS cert generator & ESP32 MCP helper scripts
└── docs/linkedin/       # 4K architecture & benchmark infographics + PDF carousel
```

---

## Security & Privacy

- `keys/` (OTA RSA-3072 signing key & TLS private keys) and `backups/` (full-chip flash dumps) are strictly `.gitignore`d and never committed to version control.
- Never expose unauthenticated LAN control endpoints directly to the public internet.
