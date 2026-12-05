<p align="center">
  <img src="docs/banner.png" alt="flipper: drive Flipper Zero and Proxmark 5 from your terminal, built for AI agents" width="100%">
</p>

<p align="center">
  <a href="https://github.com/flipper-hero/cli/actions/workflows/ci.yml"><img src="https://github.com/flipper-hero/cli/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <img src="https://img.shields.io/badge/macOS%20·%20Linux%20·%20Windows%20·%20FreeBSD-✓-2ea44f" alt="platforms">
  <img src="https://img.shields.io/badge/Rust-1.89%2B-F05138?logo=rust" alt="Rust">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
</p>

<p align="center">
  <b>flipper</b>: drive your Flipper Zero and Proxmark 5 (PM5) over USB, Bluetooth LE, Wi-Fi TCP and Flipper CEP bridge from one Rust binary,<br>
  with machine-readable JSON for AI agents and Day-One Flipper One support on the roadmap.
</p>
<p align="center">
  <a href="#features">Features</a> ·
  <a href="#proxmark-5-pm5">Proxmark 5 (PM5)</a> ·
  <a href="#flipper-one-day-one-roadmap">Flipper One</a> ·
  <a href="#for-agents">For agents</a> ·
  <a href="#transports">Transports</a> ·
  <a href="#getting-started">Getting started</a> ·
  <a href="#development">Development</a>
</p>

---

One command reads your Flipper Zero SD card, transmits a Sub-GHz or IR signal, emulates a badge, captures the display, bridges a Wi-Fi Marauder board, or interrogates a **Proxmark 5 (PM5)** for firmware info, BWM battery telemetry, LF/HF antenna tuning, and passive ISO 14443-A reads saved straight to Flipper `.nfc`. Every command prints human text by default and exactly one JSON document with `--json`, so scripts, AI coding agents and humans share one clean contract, with **Day-One Flipper One** support in development against public Flipper Devices specifications.

Pair it with [**FlipperHero for iOS**](https://github.com/flipper-hero/ios-app) and [**FlipperHero for Android**](https://github.com/flipper-hero/android-app) ([Google Play](https://play.google.com/store/apps/details?id=hero.flipper.app.play)): the mobile companion apps give your hardware an AI agent with code-enforced approvals and audit logs, while the CLI gives your terminal and local coding agents the same workflows over wired and wireless links.

Downloads, documentation and device guides live at [**flipper-hero.net**](https://flipper-hero.net/en/):
[CLI & AI Agent Skill](https://flipper-hero.net/en/cli/) ·
[Proxmark 5 (PM5)](https://flipper-hero.net/en/proxmark-5/) ·
[Flipper One (Day-One)](https://flipper-hero.net/en/flipper-one/) ·
[Zero vs. One vs. PM5](https://flipper-hero.net/en/compare/)

## Features

<table>
<tr>
<td width="50%" valign="top">

### 🖥️ Multi-transport hardware CLI

Flipper Zero over USB CDC (macOS, Linux, Windows, **FreeBSD**, no pairing) and Bluetooth LE (with firmware flow-control credits and on-demand Linux pairing). Proxmark 5 (PM5) over USB CDC (`9AC4:4B8F`), BWM BLE (`0xAE86`/`0xAE88`), BWM Wi-Fi TCP (`18888`), and the Flipper Zero CEP bridge (`pm5_bridge.fap`).

</td>
<td width="50%" valign="top">

### 🤖 Built for AI agents

`--json` prints exactly one JSON document on stdout, progress and hints go to stderr, and exit codes are stable (`0` ok, `1` failed, `3` not found). Bundled [`skills/flipper/SKILL.md`](skills/flipper/SKILL.md) teaches Claude Code, Cursor and Codex the full command map, and `flipper raw` exposes the whole protobuf RPC surface.

</td>
</tr>
<tr>
<td valign="top">

### 📟 Flipper Zero + Proxmark 5

Flipper Zero storage transfers with verification, app lifecycle, Sub-GHz/IR transmit, NFC/RFID/iButton emulation, 128×64 display capture (PNG or ASCII), button input, GPIO, firmware updates and Marauder bridge. Plus PM5 firmware capabilities, BWM battery/BLE/Wi-Fi/power controls, LF/HF antenna tuning and ISO 14443-A reads saved to `.nfc`.

</td>
<td valign="top">

### 🛡️ Predictable safety + Day-One Flipper One

`bad-usb load` never starts a script automatically: the operator presses Run on the device. Destructive commands do only what you asked, firmware quirks surface as clear errors, and the same Rust binary and `--json` contract are tracking public Flipper One specifications (`Flipper OS`, `FlipCTL`, `RP2350B` MCU RPC).

</td>
</tr>
</table>

## For agents

Add the bundled skill to your coding agent (Claude Code, Cursor, Codex, …):

```sh
cp -r skills/flipper ~/.claude/skills/flipper
```

[`skills/flipper/SKILL.md`](skills/flipper/SKILL.md) teaches it the command map for both Flipper Zero and Proxmark 5 (`PM5`), the single-document `--json` contract, exit codes, cross-device `hf14a --save-to-flipper` workflows, and closed-loop `screen --ascii` + `press` UI automation. The CLI itself is a low-level tool that executes what it is told: risk classification, hold-to-approve confirmation and audit logs live in the FlipperHero [iOS](https://github.com/flipper-hero/ios-app) and [Android](https://github.com/flipper-hero/android-app) apps.

## Transports

### Flipper Zero transports

| | USB (`--transport usb`) | Bluetooth LE (`--transport ble`) |
|---|---|---|
| Platforms | macOS, Linux, Windows, FreeBSD | macOS, Linux, Windows |
| Setup | plug in (`0483:5740`) | pair once, then connect |
| Pairing | none | macOS: automatic dialog; Linux: this CLI pairs over D-Bus (confirm the code on the Flipper); Windows: pair once in Settings |

`--transport auto` (the default) uses USB when a Flipper port exists and falls back to Bluetooth. The RPC layer is identical on both links; the Bluetooth transport additionally implements the firmware's flow-control credits. A connect that fails once is retried immediately, because a previous CLI process sometimes still holds the port briefly.

On macOS the first Bluetooth use asks for terminal Bluetooth permission (System Settings > Privacy & Security > Bluetooth); `flipper scan` fails with a hint instead of hanging when permission is missing.

Device behaviors worth knowing:

- **`bad-usb load` over USB ends your connection.** The Bad KB app switches the device's USB port to keyboard mode, so the CLI's own link disappears. The CLI warns before loading and treats the drop as the expected outcome; exit the app on the device (Back) to get the serial port back. Over BLE the link survives.
- **An RPC-started app belongs to the session that started it.** `app exit` from a later `flipper` invocation cannot close another invocation's app (the firmware answers `APP_NOT_RUNNING`): exit it on the device, or use `tx`/`emulate`, which start and stop their app within the same connection.
- **`gpio read` needs input mode first.** The firmware answers `ERROR_GPIO_MODE_INCORRECT` for pins nobody configured; the CLI turns that into a hint. Use `gpio set <pin> --input [--pull up|down|none]`, or `--output` explicitly.
- **Loader names are firmware-dependent.** `tx`/`emulate` start apps by loader name (`Sub-GHz`, `NFC`, …). Compiled-in apps are always known; firmware builds that ship the main apps as external FAPs may reject some names, and the CLI surfaces that as a clear error.

## Commands

```
flipper scan [--duration S]        find Flippers over Bluetooth
flipper ports                      list USB serial ports that look like a Flipper
flipper info                       device, power and storage facts
flipper battery                    level, state, health
flipper ls [PATH]                  list a directory (default /ext)
flipper stat PATH                  one entry
flipper cat PATH                   print bytes to stdout (base64 with --json)
flipper get PATH [OUT]             download
flipper put LOCAL [PATH]           upload (progress on stderr)
flipper mkdir PATH                 create directory, parents included
flipper rm [--recursive] PATH      delete
flipper mv FROM TO                 rename or move
flipper tx FILE [--button B]       send a .sub or .ir signal once
flipper emulate FILE               emulate .nfc/.rfid/.ibtn until Ctrl-C or --duration
flipper bad-usb load FILE          load a script (the operator presses Run)
flipper app start NAME [ARGS]      start an app by loader name; app exit; app error
flipper screen [OUT.png|--ascii]   capture the 128x64 display
flipper press KEY [--long]         up, down, left, right, ok, back
flipper alert                      beep, blink, vibrate
flipper reboot [--updater]         restart
flipper update MANIFEST            stage an update package, reboot into the updater
flipper raw '{"content":{...}}'    raw protobuf RPC as JSON (proto3 mapping)
flipper gpio set|read|write PIN    header pins
flipper marauder commands|list|stations|ssids|scan|sniff|attack|stop
flipper pm5 ports|scan|info|battery|tune|alert|rgb|bwm|hf14a
```

Global flags: `--json`, `--transport auto|usb|ble`, `--device ID` (Bluetooth id or name from `scan`), `--port PATH` (USB device path), `--timeout SECONDS`.

### Proxmark 5 (PM5)

`flipper pm5` speaks the RRG / Iceman Proxmark3 NG frame protocol directly to a **Proxmark 5 (`PM5`)** across four transports without external Python or Proxmark client wrappers:

| Transport | Flag | Endpoint | Platforms |
|---|---|---|---|
| USB CDC | `--pm5-transport usb [--pm5-port PATH]` | VID:PID `9AC4:4B8F` (button-side USB-C) | macOS, Linux, Windows, FreeBSD |
| BWM Bluetooth LE | `--pm5-transport ble [--pm5-device ID]` | GATT `0xAE86` / `0xAE88` | macOS, Linux, Windows |
| BWM Wi-Fi TCP | `--pm5-transport tcp --host IP[:18888]` | ESP32-C2 TCP bridge (port `18888`) | macOS, Linux, Windows, FreeBSD |
| Flipper CEP Bridge | `--pm5-transport flipper` | [`pm5_bridge.fap`](firmware/pm5_bridge/README.md) over Flipper USB or BLE | macOS, Linux, Windows |

Under the default `--pm5-transport auto`, the CLI tries `--host` Wi-Fi TCP if specified, then PM5 USB, then PM5 BLE, and finally the Flipper Zero CEP bridge.

```sh
flipper pm5 ports
flipper pm5 scan --duration 4
flipper pm5 info --json
flipper pm5 battery
flipper pm5 tune
flipper pm5 alert
flipper pm5 rgb 0 255 128            # 0 0 0 releases LED back to power indicator
flipper pm5 hf14a --save-to-flipper /ext/nfc/badge.nfc
flipper pm5 bwm ble-status
flipper pm5 bwm name --set Proxmark5
flipper pm5 bwm wifi-status
flipper pm5 bwm wifi-up --ssid MyWiFi --pwd secret --port 18888 --hostname Proxmark5
flipper pm5 --host 192.168.1.55 info --json
flipper pm5 bwm wifi-stop
flipper pm5 bwm autooff --on --idle 600 --unplug off
flipper pm5 bwm powersave --on
flipper pm5 --pm5-transport flipper info --json
```

Use `--pm5-transport flipper` when the Proxmark 5 is wired to a Flipper Zero GPIO CEP transfer module (`Type-C Extended Port`): install [`firmware/pm5_bridge/`](firmware/pm5_bridge/README.md) at `/ext/apps/GPIO/pm5_bridge.fap`, then drive the PM5 over your existing Flipper USB or BLE session. Full cross-app workflows (including FlipperHero mobile apps) are documented at [**flipper-hero.net/en/proxmark-5/**](https://flipper-hero.net/en/proxmark-5/).

### Marauder board over the Flipper GPIO header

The `marauder` commands use the small FAP in
[`firmware/marauder_bridge/`](firmware/marauder_bridge/README.md) to bridge
Flipper RPC to the Marauder's 115200-baud UART on GPIO pins 13/14. Build it with
the Flipper firmware SDK matching your device, then install it at
`/ext/apps/GPIO/marauder_bridge.fap`. A prebuilt Momentum FAP is on the
[Marauder Bridge release](https://github.com/flipper-hero/cli/releases/tag/marauder-bridge-v0.1.0);
the linked guide covers installation and firmware compatibility. For a local
Momentum firmware checkout:

```sh
ln -s /absolute/path/to/cli/firmware/marauder_bridge /absolute/path/to/Momentum-Firmware/applications_user/marauder_bridge
cd /absolute/path/to/Momentum-Firmware
./fbt fap_marauder_bridge
flipper put build/f7-firmware-C/.extapps/marauder_bridge.fap /ext/apps/GPIO/marauder_bridge.fap
```

Remove only the temporary `applications_user/marauder_bridge` symlink after
building. The bridge accepts a fixed command set, not arbitrary serial input.

```sh
flipper marauder commands
flipper marauder scan --duration 10
flipper marauder list
flipper marauder stations
flipper marauder ssids
flipper marauder sniff beacon --duration 5
flipper marauder attack deauth --ap 2 --duration 3
flipper marauder attack probe --ssid 0 --duration 3
flipper marauder attack beacon --duration 3
flipper marauder attack rickroll --duration 3
```

`deauth` requires one AP index from `list`; `probe` requires one Wi-Fi name
index from `ssids`. Scans and radio tests
stop automatically; the FAP also sends `stopscan` when its RPC session closes.
`--json` returns the bounded, sanitized serial response and parsed access points.
The CLI has no approval layer: run transmitting modes only on systems you are
authorized to test. The companion FlipperHero iOS and Android open-source editions offer these modes with hold-to-approve confirmation before each transmission.

## Flipper One (Day-One roadmap)

Flipper Devices is building **Flipper One** as a Layer-1 IP networking companion to Flipper Zero's Layer-0 radio multi-tool (Rockchip `RK3576` + Raspberry Pi `RP2350B` co-MCU running Debian-based **Flipper OS** with Btrfs profiles, the **FlipCTL** Slint UI on a 256×144 panel, dual Gigabit Ethernet, Wi-Fi 6E `MT7921AUN`, BLE 5.2, and multi-function USB-C gadget/SSH mode; see the [official Flipper One docs](https://docs.flipper.net/one)).

`flipper` is actively tracking public Flipper One specifications (`flipperone-mcu-protobuf`, FlipCTL display/input RPC, and USB-C SSH/serial transports) so the same `--json` contract, `SKILL.md` agent interface, and terminal workflows work on Day One alongside Flipper Zero and Proxmark 5. Follow progress on [**flipper-hero.net/en/flipper-one/**](https://flipper-hero.net/en/flipper-one/).

## Getting started

**Prebuilt binaries** for macOS (Apple silicon, Intel, universal), Linux
(`x86_64`, `aarch64`), Windows and FreeBSD with `sha256sums.txt` are on the
[releases page](https://github.com/flipper-hero/cli/releases):

```sh
tar xzf flipper-0.3.0-aarch64-apple-darwin-universal.tar.gz
./flipper info
./flipper pm5 info
```

**Or build from source** (Rust 1.89+, no protobuf compiler needed because the
generated bindings are committed):

```sh
git clone https://github.com/flipper-hero/cli.git
cd cli
cargo install --path crates/flipper-cli
flipper info
```

`--transport auto` finds Flipper Zero over USB or BLE (`--device <id from scan>`);
`--pm5-transport auto` finds Proxmark 5 over `--host` TCP, USB, BLE, or the Flipper CEP bridge.

## Development

```sh
cargo test          # framing, Flipper RPC & PM5 NG protocol against simulated devices: no hardware, no network
cargo clippy --all-targets -- -D warnings
cargo run -p genproto            # regenerate protobuf bindings (needs protoc)
cargo run -p flipper-usb --example probe -- /dev/cu.usbmodem…    # raw serial debugging aid
```

Tests use in-memory simulated devices answering real Flipper protobuf RPC and PM5 NG frames, mirroring the FlipperHero mobile apps' test conventions: response matching, chunked transfers, error statuses, timeouts, transmit press/hold/release sequences, screen capture, raw JSON, BWM BLE/Wi-Fi telemetry, and FAT storage path semantics.

### Hardware test suite

Against a real **Flipper Zero** attached over USB:

```sh
cargo test -p flipper-cli --test hardware -- --ignored --test-threads=1
```

Twelve tests exercise the live Flipper Zero: ping, info, storage, a 200 KB
multi-chunk round trip with content hashing, empty-file round trip, rename,
the app start/exit handshake, NFC emulation, screen capture, a closed-loop
press test (`ok` must visibly change the screen, `back` must close it), a GPIO
cycle, raw JSON, and the update-rejection path. Everything writes only under
`/ext/.flipper-test` and cleans up; tests serialize on the port so they are
order-independent. Deliberately excluded: Sub-GHz transmission (real RF) and
`bad-usb load` (cuts the USB link the suite runs on). Set `FLIPPER_TEST_PORT`
to pin a specific serial device.

Against a real **Proxmark 5 (PM5)** attached over USB (button-side port):

```sh
cargo test -p flipper-cli --test pm5_hardware -- --ignored --nocapture --test-threads=1
```

Three tests exercise the live Proxmark 5 over USB (`usb_ping_without_and_with_crc`, `usb_capabilities_version_and_bwm_status`, and `usb_antenna_tune_hf14a_and_rgb_cycle`): ping with and without CRC-14443A, capabilities/version/battery/CEP/BLE/Wi-Fi/autooff status, LF & HF antenna sweep (`256` points), passive ISO 14443-A read, and RGB LED control + restore.

Layout:

| Path | What |
|---|---|
| `crates/flipper-core` | framing, Flipper RPC + PM5 NG protocol, TCP transport, device API |
| `crates/flipper-usb` | CDC-ACM serial transports for Flipper (`0483:5740`) and PM5 (`9AC4:4B8F`) |
| `crates/flipper-ble` | btleplug BLE transports for Flipper (flow credits) and PM5 BWM (`0xAE86`/`0xAE88`) |
| `crates/flipper-cli` | the `flipper` binary (`Flipper Zero`, `marauder`, `pm5`) |
| `crates/genproto` | regenerates `flipper-core/src/pb` from `protos/` |
| `firmware/marauder_bridge` | Flipper GPIO UART bridge FAP for ESP32 Marauder (`/ext/apps/GPIO/marauder_bridge.fap`) |
| `firmware/pm5_bridge` | Flipper CEP bridge FAP for Proxmark 5 (`/ext/apps/GPIO/pm5_bridge.fap`) |
| `skills/flipper` | agent skill: how to drive Flipper Zero & Proxmark 5 from Claude Code, Cursor and Codex |
| `protos/` | vendored from [flipperzero-protobuf](https://github.com/flipperdevices/flipperzero-protobuf), see `protos/PROVENANCE.md` |

## Credits and legal

Protocol knowledge comes from the FlipperHero [iOS](https://github.com/flipper-hero/ios-app) and [Android](https://github.com/flipper-hero/android-app) apps, [flipperdevices/Flipper-iOS-App](https://github.com/flipperdevices/Flipper-iOS-App), Momentum firmware sources, and RRG / Iceman Proxmark3 NG framing. Use these tools only with hardware you own and systems you are explicitly authorized to test; device radio behavior is governed by its firmware and your local regulations.

Flipper Zero and Flipper One are trademarks of Flipper Devices Inc. All other product names remain the property of their respective owners. This project is not affiliated with Flipper Devices. MIT licensed, see [LICENSE](LICENSE).
