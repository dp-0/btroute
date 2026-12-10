# AGENTS.md

Guidance for AI coding agents working in this repository. See [README.md](README.md)
for what the app does and how users run it.

## What this is

A Linux-only Rust crate, `bt-bridge`, that routes audio from a Bluetooth-paired
phone (A2DP source) to the laptop's PipeWire output. One binary, `btroute` (crate `crates/btroute`):

- No arguments: opens the window (eframe/egui, tray icon).
- A command (`status`, `up`, `connect`, `audio`, `relay`, `logs`, `autostart`,
  `settings`): runs the CLI, with no window. Each GUI control has a matching command.
  Keep the two in step: a new GUI action gets a CLI command in the same change.
- `--tray`: opens the window hidden in the tray (used by start-at-login).

Shared library `bt_bridge` (crate `crates/bt-bridge`) holds all BlueZ, PipeWire,
engine, settings, and autostart code. The binary depends on it.

Keep the CLI path free of window setup: `main.rs` must start the window only
when no command is given. Shared code goes in `bt-bridge`. Trim dependencies
that are not used; check with grep before adding a new one.

## Layout

```
Cargo.toml                  workspace (members: crates/bt-bridge, crates/btroute)
crates/bt-bridge/           library
  Cargo.toml                [lib] path = "lib.rs"
  lib.rs                    modules: audio, autostart, bt, engine, settings, state
  bt.rs                     BlueZ via bluer on Linux (adapter, devices, pairing, A2DP); other platforms report unavailable
  audio.rs                  pactl / pw-cli queries; pw-loopback lifecycle (Loopbacks)
  engine.rs                 window background engine on its own thread (Cmd / Event channels)
  state.rs                  bridged-phone state file (~/.config/btroute/bridged.tsv)
  settings.rs               user settings file (~/.config/btroute/settings.conf)
  autostart.rs              start-at-login entry: Linux .desktop, macOS LaunchAgent; runs `--tray`
crates/btroute/              the binary
  Cargo.toml                [[bin]] btroute, path = "main.rs"
  main.rs                   argument parsing; no command opens the window
  gui.rs                    window (eframe/egui), Settings tab; run(start_hidden)
  tray.rs                   tray: StatusNotifierItem (ksni) on Linux, status item (tray-icon) on macOS
  relay.rs                  CLI relay loop
```

Each crate keeps its files flat in its own folder. There is no `src/` folder.

## Commands

```sh
cargo build --release     # target/release/btroute
cargo test --workspace    # unit tests only; no Bluetooth or PipeWire needed
cargo clippy --all-targets
cargo fmt --check
```

Manual checks need a real adapter and a paired phone:

```sh
cargo run -p btroute -- status
cargo run -p btroute -- relay --dry-run
```

Do not run `btroute up`, `btroute relay`, or the GUI on a machine you do not own
or expect to change Bluetooth state. They change adapter power, discoverability,
and audio routing.

## Architecture rules

- The GUI never calls BlueZ or PipeWire directly. It sends `Cmd`s to `Engine`
  and renders `Event`s. Keep that boundary.
- Engine commands that wait on a pairing prompt or a long scan must run in
  `tokio::spawn`. A blocking call in the command loop deadlocks pairing
  (see the comment in `engine.rs` near `Cmd::Scan`).
- Every `pw-loopback` child must be `kill_on_drop(true)` and get
  `PR_SET_PDEATHSIG`, so it cannot outlive the process (`audio.rs`).
- Only the selected phone is relayed (`sources_to_relay`, `source_matches_mac`).
  Do not relay all `bluez_input.*` sources by default.
- Node names use MAC with underscores and uppercase (`mac_key`). Reuse that helper
  rather than building the string by hand.
- Releasing a phone means disconnecting its A2DP source profile (`set_phone_audio`
  with `false`), not the whole device. Keep the phone connected for other uses.

## Known gaps

- The GUI engine stores a `Loopbacks` set in `Relay` but never calls `sync`, so the
  GUI does not spawn `pw-loopback`. Routing there depends on PipeWire's own links.
  Confirm the intended behavior before changing it.
- `sources_to_relay` is used only in tests.
- macOS: the workspace type-checks (`cargo check --workspace --target aarch64-apple-darwin`).
  Bluetooth is Linux-only: `bt.rs` keeps the same functions on every platform, and the
  non-Linux versions return an error. Keep both versions in step when changing a function.
- Not yet run on a real Mac.
- Mac bridging is out of scope. macOS has no public API for an app to receive a phone's
  A2DP music stream, so there is no audio source to relay. Do not design a macOS audio
  backend for the bridge; Mac support stays limited to the GUI, tray, and start-at-login.
- Start-at-login and the close-to-tray setting were unit-tested for their file
  contents only, not run end to end.

## Conventions

- Rust 2021; match the existing style and run `cargo fmt` on touched files.
- Errors: `anyhow::Result` with `.context(...)` for user-facing messages.
- Put unit tests next to the code in a `#[cfg(test)] mod tests`. Tests must not
  need Bluetooth hardware or a running PipeWire.
- Keep the README in sync with user-visible behavior: GUI labels, CLI flags,
  defaults, and file locations.

## Environment notes

- Target platform: Linux with BlueZ, PipeWire, WirePlumber, `pactl`, `pw-cli`,
  `pw-loopback`, and `journalctl` on `PATH`. macOS support is intended for the GUI,
  tray, and start-at-login only. The bridge has no macOS audio backend, and the full
  crate does not build there yet (see Known gaps).
- Platform-specific code uses `cfg(target_os = ...)`. The macOS tray dependency
  (`tray-icon`) is declared in `crates/btroute/Cargo.toml` under `[target.'cfg(target_os = "macos")'.dependencies]`.
- No root is needed. Do not add steps that edit system or PipeWire configuration.
- Commit only when the user asks.
