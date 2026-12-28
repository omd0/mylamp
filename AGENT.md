# MyLamp firmware

ESP32-C3, 4 MB flash, USB Serial/JTAG on `/dev/ttyACM0`. The Rust/Embassy project is in `firmware/rust/` and the standalone web application is in `pwa/` (`make -C pwa package` from the workspace root). See each project's README.

The legacy ESP-IDF v6.1.1 application lives in `old_framework/`. Open that directory for ESP-IDF editor settings. Use only its `build-device` directory. `build`, `build-flash`, `build-device-pre-move` and generated configs from before relocation are not release images. Keep full-chip backups and signing keys private and outside version control.

## Before sending PWM

- ESP32-C3 OLED board, U1 removed. With all power disconnected, move R7 (CW, cool white) from GPIO5 to GPIO0 and R8 (WW, warm white) from GPIO4 to GPIO1. Verify the MCU side of both resistors and confirm GPIO0/1 are free on this board revision before testing.
- Disconnect the unidentified GPIO3 wire. GPIO4 previously read HIGH at zero duty; the cause is unknown. Leave GPIO3–6 alone. OLED and touch are not initialized.
- Keep the gate networks, four 6R2 resistors and common LED+ rail intact. Use common ground. Only feed verified 5 V to a compatible VIN/5V input, never a GPIO. Avoid backfeeding USB from another supply. Do not power the board from the old logic regulator.
- Outputs start off; gate pull-downs are still needed during reset. Leave the touch electrode disconnected (no native C3 touch). Verify dark startup physically. The 5 kHz, 10-bit PWM budget is 128 counts total (~12.5% duty) split between channels. This was tested only in short pulses. Measure current and temperature under supervision before sustained operation. Disconnect power if the lamp stays lit when off.

## Legacy ESP-IDF build and first installation

Run the remaining instructions from `old_framework/` (`cd old_framework` from the workspace root).

Preserve `../keys/ota.pem` in a secure backup. Restore the same file on a new development machine. Only for a new device family with no existing key, generate it once with `mkdir -p ../keys && (umask 077; python -m espsecure generate-signing-key --version 2 --scheme rsa3072 ../keys/ota.pem)` after SDK activation. Never replace an installed device's key.

```sh
source ~/.espressif/tools/activate_idf_v6.1.1.sh
IDF_TARGET=esp32c3 idf.py -B build-device build
python -m espsecure verify-signature --version 2 --keyfile ../keys/ota.pem build-device/mylamp.bin
```

First installation requires USB for the bootloader, new partition table, OTA metadata and application. Only after authorization, verifying board identity, wiring and a private full-chip backup:

```sh
idf.py -B build-device -p /dev/ttyACM0 flash monitor
```

## Setup and checks

1. Join the `MyLamp-XXXXXX` WPA2 network using `MyLamp-Setup` (case-sensitive). Anyone nearby who knows this shared default can reconfigure Wi-Fi during setup or recovery. Stay connected without internet and open `http://192.168.4.1/` manually. Enter a 2.4 GHz WPA2 personal network and passphrase. Saved credentials are in unencrypted NVS. Setup reboots the lamp.
2. Rejoin the home network. Open the control address printed over serial or find the DHCP address on the router. Save the device update token privately. LAN controls are unauthenticated HTTP; use only on an isolated trusted LAN, never expose to the internet. The token travels over HTTP too. Signed OTA is not hardware secure boot or downgrade protection.
3. Check low brightness at cool, mixed and warm settings, then off. Verify power cycling restores Wi-Fi but leaves the lamp off. With the router unavailable, expect setup after about 30 seconds. A configured lamp retries after five minutes and uses the same default AP password on each fallback. Without stored credentials setup stays active.

## Later OTA updates

Build with the original key. Set `LAMP_IP` and `OTA_TOKEN` locally. Upload only the signed app, not the unsigned image, bootloader or merged flash. Keep power stable.

```sh
curl --fail --show-error -H "X-Update-Token: $OTA_TOKEN" -H 'Expect:' --data-binary @build-device/mylamp.bin "http://$LAMP_IP/ota"
```

Verify a bad token is rejected and a truncated file does not reboot the device. A verified upload selects the inactive slot and restarts. The new app confirms after outputs initialize, Wi-Fi gets an address and HTTP routes register. A reset before confirmation or failed first connection triggers rollback. Check serial output and control after reboot. Test rollback on a spare board before relying on unattended updates.
