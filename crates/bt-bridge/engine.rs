use std::collections::HashSet;
use std::time::Duration;

use anyhow::Result;
use std::sync::Arc;

use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::sync::oneshot;

use crate::audio::{AudioState, Loopbacks};
use crate::bt::{self, AdapterState, Bt, DeviceInfo};
use crate::state;

/// Saves which phone is bridged and its output, so the app can roll it back.
fn record_bridge(evt: &UnboundedSender<Event>, entries: &[state::Entry]) {
    if let Err(e) = state::save(&state::config_home(), entries) {
        log(evt, format!("could not save bridge state: {e:#}"));
    }
}

#[derive(Clone, Debug)]
pub enum Cmd {
    StartRelay { sink: Option<String> },
    StopRelay,
    SetSink(Option<String>),
    MakeDiscoverable { secs: u32, name: Option<String> },
    RefreshStatus,
    PowerOn,
    StopDiscoverable,
    SelectDevice(Option<String>),
    ResetAll,
    Scan,
    StopScan,
    Pair(String),
    Connect(String),
    PairReply(bool),
}

/// Log line for an adapter power change; `None` when nothing changed or unknown.
pub fn power_transition(prev: Option<bool>, now: Option<bool>) -> Option<&'static str> {
    match (prev, now) {
        (Some(true), Some(false)) => Some("bluetooth turned off"),
        (Some(false), Some(true)) => Some("bluetooth turned on"),
        _ => None,
    }
}

/// Phone sources to relay: only the selected device's, none without a selection.
pub fn sources_to_relay(all: &[String], selected: Option<&str>) -> Vec<String> {
    match selected {
        None => Vec::new(),
        Some(addr) => all
            .iter()
            .filter(|s| crate::audio::source_matches_mac(s, addr))
            .cloned()
            .collect(),
    }
}

#[derive(Clone, Debug)]
pub struct Status {
    pub adapter: Option<AdapterState>,
    pub devices: Vec<DeviceInfo>,
    pub sinks: Vec<String>,
    pub default_sink: Option<String>,
    pub phone_sources: Vec<String>,
    pub relay_running: bool,
    pub target: Option<String>,
    pub configured_sink: Option<String>,
    pub selected: Option<String>,
}

#[derive(Debug)]
pub enum Event {
    Log(String),
    BtLog(String),
    Status(Box<Status>),
    ResetDone,
    Scanned(Vec<DeviceInfo>),
    PairRequest { device: String, passkey: u32 },
    PairFinished(Result<(), String>),
}

pub struct Engine {
    tx: UnboundedSender<Cmd>,
    rx: UnboundedReceiver<Event>,
}

impl Engine {
    pub fn spawn() -> Self {
        let (tx, cmd_rx) = unbounded_channel();
        let (evt_tx, rx) = unbounded_channel();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("failed to start engine runtime");
            rt.block_on(engine_main(cmd_rx, evt_tx));
        });
        Self { tx, rx }
    }

    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }

    pub fn drain(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        while let Ok(ev) = self.rx.try_recv() {
            out.push(ev);
        }
        out
    }
}

struct Relay {
    links: Loopbacks,
    sink: Option<String>,
    target: Option<String>,
    selected: Option<String>,
}

fn log(evt: &UnboundedSender<Event>, msg: impl Into<String>) {
    let _ = evt.send(Event::Log(msg.into()));
}

fn describe_sink(sink: &Option<String>) -> String {
    match sink {
        None => "automatic (system default)".to_string(),
        Some(s) => s.clone(),
    }
}

async fn engine_main(mut cmds: UnboundedReceiver<Cmd>, evt: UnboundedSender<Event>) {
    let bt = match bt::open().await {
        Ok(b) => Some(Arc::new(b)),
        Err(e) => {
            log(&evt, format!("bluetooth unavailable: {e:#}"));
            None
        }
    };
    if let Some(b) = &bt {
        if let Ok(s) = bt::adapter_state(b).await {
            log(&evt, format!("adapter {} ({})", s.address, s.alias));
        }
    }
    log(&evt, "engine started — nothing is bridged until you check Bridge audio");
    record_bridge(&evt, &[]);

    let (pair_tx, mut pair_rx) = unbounded_channel::<bt::PairPrompt>();
    let _agent = match &bt {
        Some(b) => match bt::register_pairing_agent(b, pair_tx.clone()).await {
            Ok(h) => Some(h),
            Err(e) => {
                log(&evt, format!("pairing agent unavailable: {e:#}"));
                None
            }
        },
        None => None,
    };
    let mut pending_pair: Option<oneshot::Sender<bool>> = None;
    let mut last_powered: Option<bool> = None;
    tokio::spawn(bt_journal_task(evt.clone()));
    let mut scan_stop: Option<oneshot::Sender<()>> = None;

    let mut relay: Option<Relay> = None;
    let mut known: Option<HashSet<String>> = None;
    let mut status_iv = tokio::time::interval(Duration::from_secs(1));
    let mut device_iv = tokio::time::interval(Duration::from_secs(3));
    push_status(&evt, bt.as_ref(), &relay).await;

    loop {
        tokio::select! {
            cmd = cmds.recv() => {
                match cmd {
                    Some(c) => {
                        handle_cmd(&evt, bt.as_ref(), &mut relay, &mut pending_pair, &mut scan_stop, c).await
                    }
                    None => break,
                }
            }
            Some(p) = pair_rx.recv() => {
                log(&evt, format!("pairing request from {} (passkey {:06})", p.device, p.passkey));
                pending_pair = Some(p.reply);
                let _ = evt.send(Event::PairRequest { device: p.device, passkey: p.passkey });
            }
            _ = device_iv.tick() => {
                device_changes(&evt, bt.as_ref(), &mut known).await;
            }
            _ = status_iv.tick() => {
                let powered = match &bt {
                    Some(b) => bt::adapter_state(b).await.ok().map(|s| s.powered),
                    None => None,
                };
                if let Some(msg) = power_transition(last_powered, powered) {
                    log(&evt, msg);
                }
                if powered.is_some() {
                    last_powered = powered;
                }
                push_status(&evt, bt.as_ref(), &relay).await;
            }
        }
    }

    if let Some(mut r) = relay.take() {
        for m in r.links.shutdown().await {
            log(&evt, m);
        }
    }
    log(&evt, "engine stopped");
}

/// Stops the phone streaming to this laptop. Without this PipeWire keeps
/// linking the phone's audio to the default output once the relay is gone.
async fn release_phone(evt: &UnboundedSender<Event>, bt: Option<&Arc<Bt>>, addr: Option<String>) {
    let (Some(b), Some(addr)) = (bt, addr) else { return };
    match bt::set_phone_audio(b, &addr, false).await {
        Ok(()) => log(evt, format!("phone audio to laptop stopped ({addr})")),
        Err(e) => log(evt, format!("could not stop phone audio {addr}: {e:#}")),
    }
}

async fn handle_cmd(
    evt: &UnboundedSender<Event>,
    bt: Option<&Arc<Bt>>,
    relay: &mut Option<Relay>,
    pending_pair: &mut Option<oneshot::Sender<bool>>,
    scan_stop: &mut Option<oneshot::Sender<()>>,
    cmd: Cmd,
) {
    match cmd {
        Cmd::StartRelay { sink } => match relay {
            Some(r) => {
                if r.sink != sink {
                    log(evt, format!("output → {}", describe_sink(&sink)));
                    r.sink = sink;
                    r.target = None;
                }
            }
            None => {
                log(
                    evt,
                    format!("relay started — output: {}", describe_sink(&sink)),
                );
                *relay = Some(Relay {
                    links: Loopbacks::default(),
                    sink,
                    target: None,
                    selected: None,
                });
            }
        },
        Cmd::PowerOn => match bt {
            Some(b) => match bt::set_powered(b, true).await {
                Ok(()) => log(evt, "bluetooth powered on"),
                Err(e) => log(evt, format!("failed to power on: {e:#}")),
            },
            None => log(evt, "bluetooth unavailable"),
        },
        Cmd::SelectDevice(Some(addr)) => {
            let sink = relay.as_ref().and_then(|r| r.sink.clone());
            record_bridge(
                evt,
                &[state::Entry {
                    address: addr.clone(),
                    sink,
                }],
            );
            match bt {
                Some(b) => match bt::connect(b, &addr).await {
                    Ok(()) => match bt::set_phone_audio(b, &addr, true).await {
                        Ok(()) => log(evt, format!("connected {addr}")),
                        Err(e) => log(evt, format!("connected {addr}, audio profile failed: {e:#}")),
                    },
                    Err(e) => log(evt, format!("connect {addr} failed: {e:#}")),
                },
                None => log(evt, "bluetooth unavailable"),
            }
            let r = relay.get_or_insert_with(|| Relay {
                links: Loopbacks::default(),
                sink: None,
                target: None,
                selected: None,
            });
            r.selected = Some(addr.clone());
            log(evt, format!("relaying {addr}"));
        }
        Cmd::SelectDevice(None) => {
            let mut released = None;
            if let Some(r) = relay.as_mut() {
                // The phone stays connected, but stops streaming to this laptop.
                released = r.selected.take();
                record_bridge(evt, &[]);
                for m in r.links.shutdown().await {
                    log(evt, m);
                }
                log(evt, "relay stopped");
            }
            release_phone(evt, bt, released).await;
        }
        Cmd::ResetAll => {
            let mut released = None;
            if let Some(mut r) = relay.take() {
                record_bridge(evt, &[]);
                for m in r.links.shutdown().await {
                    log(evt, m);
                }
                released = r.selected.take();
            }
            release_phone(evt, bt, released).await;
            log(evt, "settings reset to default");
            let _ = evt.send(Event::ResetDone);
        }
        Cmd::StopRelay => {
            let mut released = None;
            if let Some(mut r) = relay.take() {
                for m in r.links.shutdown().await {
                    log(evt, m);
                }
                released = r.selected.take();
                log(evt, "relay stopped");
            }
            release_phone(evt, bt, released).await;
        }
        Cmd::SetSink(sink) => match relay {
            Some(r) => {
                if r.sink != sink {
                    log(evt, format!("output → {}", describe_sink(&sink)));
                    r.sink = sink;
                    r.target = None;
                }
            }
            None => log(evt, "relay is stopped — start it first"),
        },
        Cmd::StopDiscoverable => match bt {
            Some(b) => match bt::set_discoverable(b, false).await {
                Ok(()) => log(evt, "discoverable stopped"),
                Err(e) => log(evt, format!("failed to stop discoverable: {e:#}")),
            },
            None => log(evt, "bluetooth unavailable"),
        },
        Cmd::MakeDiscoverable { secs, name } => match bt {
            Some(b) => match bt::prepare(b, name, secs).await {
                Ok(()) => log(evt, format!("adapter discoverable & pairable for {secs}s")),
                Err(e) => log(evt, format!("failed to configure adapter: {e:#}")),
            },
            None => log(evt, "bluetooth unavailable"),
        },
        Cmd::StopScan => {
            if let Some(tx) = scan_stop.take() {
                let _ = tx.send(());
            }
        }
        Cmd::Scan => match bt {
            Some(b) => {
                let b = b.clone();
                let evt = evt.clone();
                let (stop_tx, stop_rx) = oneshot::channel();
                *scan_stop = Some(stop_tx);
                log(&evt, "scanning for new devices (up to 20s)…");
                // Spawned: a blocking scan/pair here would stall the loop that
                // delivers pairing prompts to the window (deadlock).
                tokio::spawn(async move {
                    match bt::scan(&b, 20, stop_rx).await {
                        Ok(list) => {
                            let _ = evt.send(Event::Scanned(list));
                        }
                        Err(e) => log(&evt, format!("scan failed: {e:#}")),
                    }
                });
            }
            None => log(evt, "bluetooth unavailable"),
        },
        Cmd::Connect(addr) => match bt {
            Some(b) => {
                let b = b.clone();
                let evt = evt.clone();
                log(&evt, format!("connecting {addr}…"));
                // Spawned: a connect can take seconds and must not stall the command loop.
                tokio::spawn(async move {
                    match bt::connect(&b, &addr).await {
                        Ok(()) => log(&evt, format!("connected {addr}")),
                        Err(e) => log(&evt, format!("connect {addr} failed: {e:#}")),
                    }
                });
            }
            None => log(evt, "bluetooth unavailable"),
        },
        Cmd::Pair(addr) => match bt {
            Some(b) => {
                let b = b.clone();
                let evt = evt.clone();
                tokio::spawn(async move {
                    let r = bt::pair(&b, &addr).await.map_err(|e| format!("{e:#}"));
                    let _ = evt.send(Event::PairFinished(r));
                });
            }
            None => log(evt, "bluetooth unavailable"),
        },
        Cmd::PairReply(accept) => match pending_pair.take() {
            Some(tx) => {
                let _ = tx.send(accept);
            }
            None => log(evt, "no pairing request is waiting"),
        },
        Cmd::RefreshStatus => {}
    }
    push_status(evt, bt, relay).await;
}

/// Streams the Bluetooth service journal into the GUI. Ends when journalctl exits.
async fn bt_journal_task(evt: UnboundedSender<Event>) {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::process::Command;

    let mut child = match Command::new("journalctl")
        .args(["-u", "bluetooth", "-f", "-n", "100", "-o", "short-iso", "--no-pager"])
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            log(&evt, format!("bluetooth log unavailable: {e}"));
            return;
        }
    };
    let Some(out) = child.stdout.take() else {
        return;
    };
    let mut lines = BufReader::new(out).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let _ = evt.send(Event::BtLog(line));
    }
}

async fn device_changes(
    evt: &UnboundedSender<Event>,
    bt: Option<&Arc<Bt>>,
    known: &mut Option<HashSet<String>>,
) {
    let Some(bt) = bt else { return };
    let Ok(devices) = bt::devices(bt).await else {
        return;
    };
    let current: HashSet<String> = devices
        .iter()
        .filter(|d| d.connected)
        .map(|d| format!("{} {}", d.address, d.name))
        .collect();
    if let Some(prev) = known {
        for gone in prev.difference(&current) {
            log(evt, format!("disconnected: {gone}"));
        }
        for added in current.difference(prev) {
            log(evt, format!("connected: {added}"));
        }
    }
    *known = Some(current);
}

async fn push_status(evt: &UnboundedSender<Event>, bt: Option<&Arc<Bt>>, relay: &Option<Relay>) {
    let (adapter, devices) = match bt {
        Some(b) => (
            bt::adapter_state(b).await.ok(),
            bt::devices(b).await.unwrap_or_default(),
        ),
        None => (None, Vec::new()),
    };
    let audio = AudioState::query().await.ok();
    let status = Status {
        adapter,
        devices,
        sinks: audio.as_ref().map(|a| a.sinks.clone()).unwrap_or_default(),
        default_sink: audio.as_ref().and_then(|a| a.default_sink.clone()),
        phone_sources: audio
            .as_ref()
            .map(|a| a.phone_sources())
            .unwrap_or_default(),
        relay_running: relay.is_some(),
        target: relay.as_ref().and_then(|r| r.target.clone()),
        configured_sink: relay.as_ref().and_then(|r| r.sink.clone()),
        selected: relay.as_ref().and_then(|r| r.selected.clone()),
    };
    let _ = evt.send(Event::Status(Box::new(status)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_relayed_without_selection() {
        let all = vec!["bluez_input.B8_1E_A4_85_C7_20.1".to_string()];
        assert!(sources_to_relay(&all, None).is_empty());
    }

    #[test]
    fn only_selected_phone_is_relayed() {
        let all = vec![
            "bluez_input.B8_1E_A4_85_C7_20.1".to_string(),
            "bluez_input.AA_BB_CC_DD_EE_FF.1".to_string(),
        ];
        assert_eq!(
            sources_to_relay(&all, Some("AA:BB:CC:DD:EE:FF")),
            vec!["bluez_input.AA_BB_CC_DD_EE_FF.1".to_string()]
        );
    }

    #[test]
    fn logs_when_bluetooth_is_turned_off() {
        assert_eq!(
            power_transition(Some(true), Some(false)),
            Some("bluetooth turned off")
        );
    }

    #[test]
    fn logs_when_bluetooth_is_turned_on() {
        assert_eq!(
            power_transition(Some(false), Some(true)),
            Some("bluetooth turned on")
        );
    }

    #[test]
    fn no_log_without_a_change() {
        assert_eq!(power_transition(Some(true), Some(true)), None);
        assert_eq!(power_transition(None, Some(true)), None);
    }
}
