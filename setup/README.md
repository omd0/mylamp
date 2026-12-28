# MyLamp AP Wi-Fi Setup

A tiny, zero-dependency single HTML page (`index.html`) designed to be served alongside the ESP32-C3 access point mode (`http://192.168.4.1/`). There is no build step.

## Contract

- Validates UTF-8 byte lengths on the client before submitting:
  - SSID: 1–32 bytes, no NUL or newline (`\n`, `\r`) bytes.
  - Password: 8–63 bytes, no NUL or newline (`\n`, `\r`) bytes.
- Submits `POST /wifi` with header `X-Setup: 1` and body `${ssid}\n${password}`, matching the contract in `../old_framework/main/network.c`.
- Displays the server response text or a connection-lost message if the request fails.

For daily schedule management over home Wi-Fi, see [`../pwa/`](../pwa/).
