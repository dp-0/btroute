//! BT Bridge. With no arguments it opens the window. With a command it runs
//! the command-line tool. `--tray` opens the window hidden in the tray
//! (used by start-at-login).

mod gui;
mod icon;
mod relay;
mod tray;

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};

use bt_bridge::{audio, autostart, bt, settings, state};

#[derive(Parser)]
#[command(
    name = "btroute",
    version,
    about = "Phone → laptop → speaker Bluetooth audio bridge (Linux). No command opens the window."
)]
struct Cli {
    /// Open the window hidden in the tray (used by start-at-login)
    #[arg(long)]
    tray: bool,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Clone, Copy, ValueEnum)]
enum Switch {
    On,
    Off,
}

impl Switch {
    fn is_on(self) -> bool {
        matches!(self, Switch::On)
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// Show adapter, paired devices and audio routing state
    Status,
    /// Power on the adapter and make it discoverable/pairable for the phone
    Up {
        /// Bluetooth name this laptop advertises (e.g. "Office Hub")
        #[arg(long)]
        name: Option<String>,
        /// How long the adapter stays discoverable, in seconds (0 = forever)
        #[arg(long, default_value_t = 300)]
        discoverable_secs: u32,
    },
    /// List output devices you can pass to --sink (the GUI's output selector)
    Outputs,
    /// Connect a paired device (the GUI's Connect button)
    Connect {
        /// Device address, e.g. B8:1E:A4:85:C7:20
        address: String,
    },
    /// Bridge a phone's audio to this laptop (the GUI's Bridge audio checkbox)
    Audio {
        #[command(subcommand)]
        action: AudioCmd,
    },
    /// Relay audio from every connected phone to the output (advanced)
    Relay {
        /// Output sink node name (default: system default sink)
        #[arg(long)]
        sink: Option<String>,
        /// PipeWire poll interval in milliseconds
        #[arg(long, default_value_t = 500)]
        poll_ms: u64,
        /// Log what would be linked without spawning anything
        #[arg(long)]
        dry_run: bool,
    },
    /// Show recent Bluetooth service log lines (the GUI's Bluetooth Log tab)
    Logs {
        /// Number of lines to show
        #[arg(short = 'n', long, default_value_t = 100)]
        lines: u32,
    },
    /// Start BT Bridge at login: `on`, `off`, or no argument to show the state
    Autostart {
        state: Option<Switch>,
    },
    /// Show settings, or change one: `--stay-in-tray on|off`
    Settings {
        /// Closing the window hides it to the tray instead of quitting
        #[arg(long, value_enum)]
        stay_in_tray: Option<Switch>,
    },
}

#[derive(Subcommand)]
enum AudioCmd {
    /// Connect the phone and relay its audio until Ctrl-C (which releases the phone)
    On {
        /// Phone address, e.g. B8:1E:A4:85:C7:20
        address: String,
        /// Output sink node name (default: system default sink)
        #[arg(long)]
        sink: Option<String>,
        /// PipeWire poll interval in milliseconds
        #[arg(long, default_value_t = 500)]
        poll_ms: u64,
        /// Log what would be linked without spawning anything
        #[arg(long)]
        dry_run: bool,
    },
    /// Stop the phone streaming to this laptop (it stays connected)
    Off {
        /// Phone address
        address: String,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        None => gui::run(cli.tray).map_err(|e| anyhow::anyhow!("window failed: {e}")),
        Some(cmd) => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(run_command(cmd)),
    }
}

async fn run_command(cmd: Cmd) -> Result<()> {
    match cmd {
        Cmd::Status => status().await,
        Cmd::Up {
            name,
            discoverable_secs,
        } => up(name, discoverable_secs).await,
        Cmd::Outputs => outputs().await,
        Cmd::Connect { address } => {
            let bt = bt::open().await?;
            bt::connect(&bt, &address).await?;
            println!("connected {address}");
            Ok(())
        }
        Cmd::Audio { action } => match action {
            AudioCmd::On {
                address,
                sink,
                poll_ms,
                dry_run,
            } => relay::run(sink, poll_ms, dry_run, Some(address)).await,
            AudioCmd::Off { address } => {
                let bt = bt::open().await?;
                bt::set_phone_audio(&bt, &address, false).await?;
                println!("phone audio to laptop off ({address})");
                Ok(())
            }
        },
        Cmd::Relay {
            sink,
            poll_ms,
            dry_run,
        } => relay::run(sink, poll_ms, dry_run, None).await,
        Cmd::Logs { lines } => logs(lines),
        Cmd::Autostart { state } => {
            if let Some(s) = state {
                autostart::set_enabled(s.is_on())?;
            }
            println!("start at login: {}", on_off(autostart::is_enabled()));
            Ok(())
        }
        Cmd::Settings { stay_in_tray } => {
            let dir = state::config_home();
            let mut current = settings::load(&dir);
            if let Some(s) = stay_in_tray {
                current.stay_in_tray = s.is_on();
                settings::save(&dir, &current)?;
            }
            println!("stay in tray: {}", on_off(current.stay_in_tray));
            Ok(())
        }
    }
}

/// Lists the output devices, marking the system default. Pass a name to `--sink`.
async fn outputs() -> Result<()> {
    let state = audio::AudioState::query().await?;
    let default = state.default_sink.as_deref();
    println!(
        "automatic (system default): {}",
        default.unwrap_or("(none)")
    );
    if state.sinks.is_empty() {
        println!("no output devices found");
        return Ok(());
    }
    println!("outputs (use the name with --sink):");
    for s in &state.sinks {
        let mark = if Some(s.as_str()) == default { "*" } else { " " };
        println!("  {mark} {s}  [{}]", audio::describe(s));
    }
    Ok(())
}

fn on_off(on: bool) -> &'static str {
    if on {
        "on"
    } else {
        "off"
    }
}

/// Prints the last `lines` lines of the Bluetooth service journal.
fn logs(lines: u32) -> Result<()> {
    let out = std::process::Command::new("journalctl")
        .args(["-u", "bluetooth", "-n", &lines.to_string(), "-o", "short-iso", "--no-pager"])
        .output()?;
    if !out.status.success() {
        anyhow::bail!(
            "journalctl failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    print!("{}", String::from_utf8_lossy(&out.stdout));
    Ok(())
}

async fn up(name: Option<String>, discoverable_secs: u32) -> Result<()> {
    let bt = bt::open().await?;
    bt::prepare(&bt, name, discoverable_secs).await?;
    let state = bt::adapter_state(&bt).await?;
    println!("adapter {} ({}) is ready", state.address, state.alias);
    println!(
        "  powered={} discoverable={} pairable={} (discoverable for {}s)",
        state.powered, state.discoverable, state.pairable, discoverable_secs
    );
    println!("pair your phone now, then run: btroute audio on <ADDRESS>");
    Ok(())
}

async fn status() -> Result<()> {
    println!("Bluetooth");
    match bt::open().await {
        Ok(bt) => match bt::adapter_state(&bt).await {
            Ok(state) => {
                println!("  adapter {}  alias {:?}", state.address, state.alias);
                println!(
                    "  powered={} discoverable={} pairable={}",
                    state.powered, state.discoverable, state.pairable
                );
                for d in bt::devices(&bt).await? {
                    let live = if d.connected { "connected" } else { "offline " };
                    println!(
                        "  {}  {:<28} {}  paired={} trusted={}  {}",
                        d.address, d.name, live, d.paired, d.trusted, d.kind
                    );
                }
            }
            Err(e) => println!("  error reading adapter: {e:#}"),
        },
        Err(e) => println!("  unavailable: {e:#}"),
    }

    println!("Audio");
    match audio::AudioState::query().await {
        Ok(state) => {
            if let Some(d) = &state.default_sink {
                println!("  default sink: {d}  [{}]", audio::describe(d));
            } else {
                println!("  default sink: (none)");
            }
            for s in &state.sinks {
                println!("  sink:   {s:<55} [{}]", audio::describe(s));
            }
            for s in &state.sources {
                println!("  source: {s:<55} [{}]", audio::describe(s));
            }
            let phone = state.phone_sources();
            if phone.is_empty() {
                println!("  phone stream: not active (pair the phone and start playback)");
            } else {
                println!("  phone stream: {}", phone.join(", "));
            }
        }
        Err(e) => println!("  pactl failed: {e:#}"),
    }

    println!("Relay");
    match audio::active_loopback_nodes().await {
        Ok(nodes) if nodes.is_empty() => println!("  no active links"),
        Ok(nodes) => {
            for n in nodes {
                println!("  active link: {n}");
            }
        }
        Err(e) => println!("  pw-cli failed: {e:#}"),
    }
    Ok(())
}
