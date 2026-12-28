# MyLamp — ESP32-C3 / Embassy

Experimental Rust firmware, separate from the ESP-IDF C application. Open this directory as a Rust workspace. Rustup selects the pinned compiler and RISC-V target locally. The application uses esp-hal and esp-rtos, not an ESP-IDF runtime. It uses the ESP bootloader image descriptor and partition format.

From this directory:

```sh
cargo build --release --locked
cargo test --locked --lib --target "$(rustc -vV | sed -n 's/^host: //p')"
cargo fmt --check
npm --prefix ../../pwa ci
make -C ../../pwa package
export MYLAMP_UI="$PWD/../../pwa/dist/mylamp-ui.tar"
cargo clippy --release --locked --features web -- -D warnings
cargo build --release --locked --features web
```

`web` imports only the supplied archive, not the UI source. The five static responses are retained in the ELF for HTTP integration. There is no Rust HTTP server, Wi-Fi association, NTP or signed OTA implementation yet. Host the PWA separately for USB use. Do not upload the ELF to the C OTA endpoint.

## Device contract

Use this directory's `partitions.csv`, not `../../old_framework/partitions.csv`. The 4 MiB layout keeps NVS, PHY, OTA metadata and both app slots in place. `settings` occupies `0x3f0000..0x400000` (exclusive end). The application stays dark on missing or incompatible layout. An app-only update cannot install a partition table. Do not flash without authorization, a private backup and the wiring/current checks in `../../AGENT.md`.

Two alternating 4 KiB sectors hold generation-numbered CRC-checked snapshots. Both contain schedule and Wi-Fi credentials together, in plaintext. An older password can remain in the previous sector. CRC detects corruption, not tampering. Existing C NVS credentials are not migrated. Only connect trusted USB hosts. No response contains credentials.

USB Serial/JTAG accepts ASCII lines terminated by LF, replies `OK` after verification or `ERR` for a rejected command. Changes replace only their part of the snapshot. The clock is never persisted.

- `S1 HH:MM:SS HH:MM-HH:MM,brightness,warmth ...` replaces the daily schedule and sets local time. No intervals clears it. Up to 12, non-overlapping, end exclusive, overnight allowed. Brightness 1–100, warmth 0–100 (cool to warm white).
- `T1 HH:MM:SS` syncs the clock without changing settings. Sync after reset, daylight-saving changes or clock drift. No sync or no active interval means off.
- `W1 ssid_hex password_hex` stores UTF-8 credentials (1–32 and 8–63 bytes respectively). Hex is not encryption.

GPIO0 cool and GPIO1 warm use 25 kHz, 10-bit PWM with a combined 128-count ceiling. Applying or syncing a schedule can energize the LEDs immediately. Sustained use and reset behavior have not been validated on hardware.
