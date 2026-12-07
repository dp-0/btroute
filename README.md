# BT Bridge — phone audio → laptop speakers

Routes music playing on your Bluetooth-paired phone to this laptop's sound
output: phone ↔ (BlueZ A2DP source) ↔ PipeWire ↔ laptop sink.

No root, no system config changes. Tested on Linux Mint 22.3 (PipeWire 1.0,
WirePlumber, BlueZ 5.72, X11).

## Requirements

- Bluetooth adapter + phone already (or willing to be) paired via BlueZ
- PipeWire + WirePlumber with A2DP support (`libspa-0.2-bluetooth`)
- Tools on `PATH`: `pactl`, `pw-cli`, `pw-loopback` (CLI relay), `journalctl`
  (GUI Bluetooth Log tab). Handy for debugging: `pw-top`.
- A logged-in desktop session (GUI needs `DISPLAY`)
- macOS: see [macOS](#macos) below. The bridge itself needs Linux (BlueZ and PipeWire).

Pair the phone with the laptop's Bluetooth (system Bluetooth settings or
`bridge up` below) **first** — the bridge only relays an existing connection.
The GUI can also pair new devices (see [GUI](#gui-recommended)).

## Build

The project is a Cargo workspace with one binary and a shared library:

| Crate | What it is |
|---|---|
| `crates/bt-bridge` | shared library (BlueZ, PipeWire, engine, settings, autostart) |
| `crates/bridge` | the `bridge` binary: the window and the command-line tool |

```sh
cargo build --release
cargo test --workspace
# binary: target/release/bridge
```

One binary, two modes:

- `bridge` with no arguments opens the window.
- `bridge <command>` runs the command-line tool (see [CLI](#cli)).
- `bridge --tray` opens the window hidden in the tray (used by start-at-login).

## GUI (recommended)

```sh
./target/release/bridge
```

Header (always visible):

| Item | Meaning |
|---|---|
| adapter name · address | this laptop's Bluetooth identity; `bridging` (green) while a phone is selected |
| **Make discoverable (60 s)** | makes the adapter discoverable and pairable for 60 seconds; shows `● discoverable` (green) and **Stop discoverable** while active. Disabled when Bluetooth is off. |

Tabs: **Devices**, **Logs** (engine events), **Bluetooth Log** (`journalctl -u bluetooth`),
**Settings**. Each log tab has **Copy** and **Clear** buttons.

Settings tab:

- **Stay in the tray when the window is closed** (on by default). When off, closing
  the window quits the app (same as **Quit** in the tray menu).
- **Start BT Bridge when I log in** (off by default). Linux: writes
  `~/.config/autostart/bt-bridge.desktop`. macOS: writes
  `~/Library/LaunchAgents/com.btbridge.gui.plist`. The entry runs `bridge --tray`,
  which opens hidden in the tray. Unticking removes the file. The entry points at the
  binary that created it, so re-tick it after moving or rebuilding the app.
- Preferences are saved in `$XDG_CONFIG_HOME/bt-bridge/settings.conf`
  (default `~/.config/bt-bridge/settings.conf`).

Devices tab:

- **Bluetooth is off.** — shown with an **Enable Bluetooth** button when the adapter is powered off.
- **Top line** — the phone you last paired, or the selected phone, or the first connected phone.
  `●` = connected, `○` = not connected. Tick **Bridge audio** to bridge it; untick to stop.
- **Output combo box** — `Automatic (system default)` or a specific sink.
- **Status line** — `streaming from <phone>` (green) when the phone is playing,
  `waiting for audio from <phone>` otherwise, plus `→ <output>`.
- **Paired devices** — every paired device with its state (`●` connected, `○` not).
  A **Connect** button appears on each device that is not connected.
- **New devices** — **Scan for new devices** (up to 20 s), then **Pair** on a
  device. A pairing request shows a passkey; **Accept** only if the same code is on the phone.

Flow: open the app → connect the phone → tick **Bridge audio** → play something
on the phone. The GUI does not start bridging on launch; nothing is bridged
until you tick the box.

With **Stay in the tray** on (the default), closing the window hides it to the
system tray. Use **Quit** in the tray menu to stop bridging and exit. With it off,
or when no tray is available, closing the window quits the app. Unticking
**Bridge audio** releases the phone: the bridge disconnects the phone's audio
profile, so the phone stops streaming to the laptop.

## CLI

Each command matches a GUI control.

```sh
# adapter, paired devices, sinks/sources, active loopbacks
bridge status

# power adapter, make it pairable/discoverable (default 300 s, 0 = forever)
bridge up --name "Office Hub" --discoverable-secs 300

# list output devices; the * is the system default (GUI: output selector)
bridge outputs

# connect a paired device (GUI: Connect button)
bridge connect B8:1E:A4:85:C7:20

# bridge a phone (GUI: Bridge audio). Connects it, relays its audio,
# prints the log, and releases the phone on Ctrl-C
bridge audio on B8:1E:A4:85:C7:20
bridge audio on B8:1E:A4:85:C7:20 --sink <NAME>   # NAME from `bridge outputs`
bridge audio on B8:1E:A4:85:C7:20 --dry-run

# stop the phone streaming to this laptop (phone stays connected)
bridge audio off B8:1E:A4:85:C7:20

# relay every connected phone, not just one (advanced)
bridge relay
bridge relay --sink alsa_output.pci-0000_00_1f3.analog-stereo
bridge relay --poll-ms 500          # poll interval in ms (default 500, minimum 100)
bridge relay --dry-run              # print what it would link

# Bluetooth service log (GUI: Bluetooth Log tab)
bridge logs                         # last 100 lines
bridge logs -n 300

# start at login (GUI: Settings tab); with no argument, shows the state
bridge autostart on
bridge autostart off
bridge autostart

# settings (GUI: Settings tab)
bridge settings                     # show
bridge settings --stay-in-tray off
```

Pairing a new phone (the GUI's **New devices** section) is not in the CLI yet.
Pair it from the GUI or your system Bluetooth settings, then use `bridge connect`.

## How it works

- Phone connects as a Bluetooth **A2DP source** → PipeWire exposes
  `bluez_input.<mac>` (one per streaming phone; several are supported).
- **CLI relay** (`bridge relay`): polls `pactl`, picks the target sink (explicit
  `--sink` or system default), and spawns one `pw-loopback -C <phone source> -P <sink>`
  per phone stream. It tears a loopback down when its stream disappears, the sink
  changes, or the relay stops.
- **GUI**: **Bridge audio** connects the phone's A2DP source profile so the phone
  streams to the laptop. The GUI does not spawn `pw-loopback` processes; the
  routing to the output is left to PipeWire.
- Loopbacks are registered `kill_on_drop` and with `PR_SET_PDEATHSIG`, so they
  never outlive the relay/GUI process.
- The GUI saves the bridged phone and its output to
  `$XDG_CONFIG_HOME/bt-bridge/bridged.tsv` (default `~/.config/bt-bridge/bridged.tsv`).
  It is cleared when bridging stops.

## Troubleshooting

- **`○ phone idle`, no sound** — start playback on the phone; confirm it is
  connected to this laptop (`bridge status`, `●` in GUI). Sources appear as
  `bluez_input.*`; if none, the phone didn't open an A2DP stream.
- **Wrong output device** — pick the output in the GUI combo box or pass
  `--sink` to `bridge relay`. Names come from `pactl list sinks short` or
  `bridge status`.
- **Laptop not visible to the phone** — press **Make discoverable (60 s)** or
  run `bridge up --discoverable-secs 0`, then pair in the phone's Bluetooth
  settings.
- **Check what's running** — `pgrep -af pw-loopback` (CLI relay links), `pw-top`
  (streams), `bridge status` (active loopbacks), or the GUI Logs tab.
- **Stale loopback after a crash** — `pkill -x pw-loopback` (or
  `pkill -x bridge` for a stuck window); the next relay start re-syncs.

## macOS

- The tray icon uses the macOS menu bar (status item). Settings, tray, and start
  at login are platform-specific code paths for Linux and macOS.
- Phone audio routing is not available on macOS. The Bluetooth stack (BlueZ) and the
  audio server (PipeWire, `pactl`, `pw-cli`, `pw-loopback`) are Linux-only, so the
  bridge reports "bluetooth unavailable" and cannot relay audio there.
- The tray and start-at-login code was type-checked for macOS, but the full app
  was not built or run on macOS.

## Layout

```
Cargo.toml                  workspace
crates/bt-bridge/           shared library (crate bt_bridge)
  lib.rs                    crate root
  bt.rs                     BlueZ adapter/device helpers, pairing agent (bluer)
  audio.rs                  pactl/pw-cli state, pw-loopback lifecycle
  engine.rs                 background engine used by the window (Cmd/Event channels)
  state.rs                  saved bridged-phone state (bridged.tsv)
  settings.rs               user settings (settings.conf)
  autostart.rs              start-at-login entry (Linux .desktop, macOS LaunchAgent)
crates/bridge/              the `bridge` binary
  main.rs                   argument parsing; no command opens the window
  gui.rs                    eframe/egui window and Settings tab
  tray.rs                   system tray (StatusNotifierItem on Linux, status item on macOS)
  relay.rs                  CLI audio relay (used by `bridge audio on` and `bridge relay`)
```

Design notes and alternatives: `../bt-audio-bridge-research.md`.
