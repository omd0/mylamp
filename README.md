# MyLamp — Bare-Metal Embedded Rust (`#![no_std]` + Embassy) on ESP32-C3

Production bare-metal **Embedded Rust** firmware for an **ESP32-C3 (RISC-V)** smart desk lamp built on **`esp-hal 1.3`**, **`esp-rtos`**, and **Embassy async** — with zero FreeRTOS runtime, zero C SDK dependencies, and a custom **zero-heap pure-Rust RFC 8446 TLS 1.3** server.

Originally prototyped in C with **ESP-IDF v6.1.1** (`old_framework/`), rewriting the firmware in **Rust `#![no_std]`** (`firmware/rust/`) produced a **17% smaller flash binary with 5× more features**, **60× less build configuration**, **25 kHz flicker-free PWM**, and dramatically faster AI-assisted development cycles.

---

## System Architecture (End-to-End)

![MyLamp End-to-End IoT Architecture](docs/linkedin/01-mylamp-architecture.png)

### Embedded Rust Firmware Highlights (`firmware/rust/`)

- **Bare-Metal Async (`#![no_std]`):** Built directly on `esp-hal`, `esp-rtos`, `embassy-executor`, and `embassy-net` (smoltcp) — cooperative state-machine tasks with a bounded **72 KB** static heap and zero FreeRTOS task stack overhead.
- **Zero-Heap Pure-Rust TLS 1.3 (`tls13.rs`, `tls.rs`):** Custom RFC 8446 server (`TLS_AES_128_GCM_SHA256`, X25519, P-256 ECDSA) running on fixed static buffers over `HTTP/80` and `HTTPS/443`.
- **25 kHz 10-bit Dual-Channel PWM (`main.rs`):** Silent, flicker-free Cool White (`GPIO0`) and Warm White (`GPIO1`) LED control with smooth fade transitions.
- **Power-Loss-Safe Dual-Sector Flash (`record.rs`, `storage.rs`):** Alternating 4 KiB generation-numbered snapshots with CRC32 verification so torn writes never corrupt stored schedules or credentials, plus A/B OTA rollback confirmation.
- **Zero-Dependency Peripherals (`oled.rs`, `touch.rs`):** Custom I2C driver for the onboard 0.42" 72×40 SSD1306 OLED (`GPIO5`/`GPIO6`), capacitive touch state machine (`GPIO7`), and USB Serial/JTAG CLI (`GPIO18`/`GPIO19`).
- **Host-Testable Core (`lib.rs`, `schedule.rs`, `settings.rs`):** Hardware-independent logic (12-window daily schedules, overnight wrap, Fajr sunrise alarm, touch FSM, PWM math, TLS 1.3) runs `cargo test` on the host in milliseconds.

---

## Hardware Wiring & Pinout

![ESP32-C3 Hardware Wiring & Pinout](docs/linkedin/04-hardware-wiring.png)

| Peripheral | GPIO | Details |
| :--- | :--- | :--- |
| **Cool White (CW) LED PWM** | `GPIO0` → `R7` | 25 kHz, 10-bit LEDC Channel 0 (moved from GPIO5) |
| **Warm White (WW) LED PWM** | `GPIO1` → `R8` | 25 kHz, 10-bit LEDC Channel 1 (moved from GPIO4) |
| **0.42" 72×40 SSD1306 OLED** | `GPIO5` (SDA), `GPIO6` (SCL) | I2C address `0x3C`, custom zero-dependency driver (`oled.rs`) |
| **Capacitive Touch (TTP223)** | `GPIO7` | Active-HIGH with internal pull-down (`touch.rs`) |
| **USB Serial / JTAG** | `GPIO18` (D-), `GPIO19` (D+) | Flashing, monitoring, and ASCII CLI (`S1`, `T1`, `W1`) |
| **Power** | `5V / VIN` + `GND` | Verified 5 V supply, common ground with LED driver board |

> See [`AGENT.md`](AGENT.md) for board-modification and electrical safety checks before energizing PWM outputs.

---

## Control Interface (PWA)

The ESP32-C3 firmware serves and pairs with a lightweight **116 KB Svelte 5 PWA** (`pwa/`) for manual dimming, color temperature tuning (`Cool daylight` ↔ `Warm amber`), 12-window daily schedules, Fajr sunrise alarm, and time sync:

<p align="center">
  <img src="docs/linkedin/pwa-screenshot-mobile.png" alt="MyLamp PWA Interface" width="380" />
</p>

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

## Why Rust + Embassy Saves AI Tokens & Cuts Dev Time

![Why Rust + Embassy Saves AI Tokens & Cuts Dev Time](docs/linkedin/03-rust-ai-dev-token-savings.png)

1. **60× Less Context Noise:** A 58-line `Cargo.toml` and small, self-contained modules (`oled.rs`, `touch.rs`, `schedule.rs`, `record.rs`) keep LLM context windows clean instead of feeding thousands of lines of `sdkconfig`, Kconfig, and C header trees.
2. **Compiler as Free QA:** The borrow checker, `clippy -D warnings`, and `deny(unwrap_used)` catch memory, concurrency, and overflow bugs in a single compile pass — avoiding token-heavy debug loops over FreeRTOS stack overflows or CMake errors.
3. **Instant Host Verification:** Hardware-independent core logic runs `cargo test` on the host in milliseconds without flashing hardware.

---

## Quick Start (Embedded Rust)

### 1. Generate Local TLS 1.3 Certificates

Private keys and certificates are excluded from version control (`/keys/`). Generate a local Root CA and ESP32-C3 leaf certificate before building:

```sh
./tools/gen-tls-certs.sh 192.168.1.234
```

### 2. Run Host Unit Tests & Lints

```sh
cd firmware/rust

# Run hardware-independent unit tests on host (ms)
cargo test --locked --lib --target "$(rustc -vV | sed -n 's/^host: //p')"

# Check formatting & strict Clippy lints
cargo fmt --check
cargo clippy --release --locked -- -D warnings
```

### 3. Build Release Firmware for ESP32-C3 (RISC-V)

```sh
cd firmware/rust
cargo build --release --locked
```

---

## Firmware Module Layout

```text
firmware/rust/
├── Cargo.toml           # 58-line manifest, LTO="fat", strict Clippy lints
├── partitions.csv       # 4 MiB flash layout (A/B OTA + dual-sector settings)
├── rust-toolchain.toml  # Pinned RISC-V toolchain (riscv32imc-unknown-none-elf)
└── src/
    ├── main.rs          # Hardware init, 25 kHz PWM loop, OLED, touch & USB CLI
    ├── lib.rs           # Hardware-independent core & PWM math (host-tested)
    ├── net.rs           # Wi-Fi (AP/STA), HTTP/HTTPS server, mDNS, NTP, A/B OTA
    ├── tls13.rs         # Zero-heap pure-Rust RFC 8446 TLS 1.3 engine
    ├── tls.rs           # Async TCP wrapper for TLS 1.3
    ├── oled.rs          # Zero-dependency SSD1306 72×40 I2C driver
    ├── touch.rs         # Capacitive touch state machine
    ├── schedule.rs      # Daily 12-window schedule & overnight wrap math
    ├── settings.rs      # Compact flash settings payload + unit tests
    ├── record.rs        # Dual-sector alternating CRC32 snapshot logic
    └── storage.rs       # Flash persistence & OTA boot confirmation
```

---

## Security & Privacy

- `keys/` (OTA RSA-3072 signing key & TLS private keys) and `backups/` (full-chip flash dumps) are strictly `.gitignore`d and never committed to version control.
- Never expose unauthenticated LAN control endpoints directly to the public internet.
