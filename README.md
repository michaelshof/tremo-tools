# tremo-tools

Cross-platform tools for ASR6601 / Tremo devices (e.g. Dragino LHT65N) without Wine:

- **tremo-cli** — UART bootloader flasher
- **tremo-gui** — egui desktop flasher
- **tremo-config-cli** — Dragino AT console over USB-TTL

## Build

```bash
cargo build --release
```

Binaries land in `target/release/`.

Tagged releases (`v*`) build natively on Linux x64, Windows x64, macOS arm64, and macOS x64 via GitHub Actions and attach archives to the GitHub Release.

## Flasher CLI (`tremo-cli`)

Talks to the on-chip UART bootloader (921600 baud by default). Auto boot-entry needs DTR→GPIO2 and RTS→RESET.

```bash
./target/release/tremo-cli ports
./target/release/tremo-cli --port /dev/cu.usbserial-XXXX connect
./target/release/tremo-cli --port /dev/cu.usbserial-XXXX read-sn
./target/release/tremo-cli --port /dev/cu.usbserial-XXXX flash 0x08000000 firmware.bin
```

Flash addresses:

| Address    | Use |
|------------|-----|
| `0x08000000` | Firmware that includes the bootloader (default) |
| `0x0800D000` | Working firmware only (bootloader already on chip) |

## GUI (`tremo-gui`)

```bash
./target/release/tremo-gui
```

Serial port + baud, up to 6 file slots (address + `.bin`), Connect / Read SN / Start / Erase All, progress + log. Flashing runs on a background thread.

## AT config CLI (`tremo-config-cli`)

LHT65N/S AT console: **9600 8N1**, CR line endings. Unlock is `ATZ` then password (default `123456`; some units use the sticker PIN). Most commands unlock automatically when needed.

```bash
./target/release/tremo-config-cli --port /dev/cu.usbserial-XXXX unlock
./target/release/tremo-config-cli --port /dev/cu.usbserial-XXXX get TDC
./target/release/tremo-config-cli --port /dev/cu.usbserial-XXXX set TDC 60000
./target/release/tremo-config-cli --port /dev/cu.usbserial-XXXX ver
./target/release/tremo-config-cli --port /dev/cu.usbserial-XXXX bat
./target/release/tremo-config-cli --port /dev/cu.usbserial-XXXX cfg
```

`cfg` dumps the full AT+CFG output (includes keys). Use a custom password with `--password …`.

## Hardware (Mac USB-TTL)

| Adapter | MCU |
|---------|-----|
| GND | GND |
| TX | RX |
| RX | TX |
| DTR | GPIO2 (download-mode select) |
| RTS | RESET |

If `connect` fails: confirm the port with `tremo-cli ports`, check DTR polarity (some adapters invert it), or hold the board’s boot / GPIO2 while resetting and retry.
