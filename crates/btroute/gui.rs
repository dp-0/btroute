use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use bt_bridge::audio::source_matches_mac;
use bt_bridge::autostart;
use bt_bridge::bt::DeviceInfo;
use bt_bridge::engine::{Cmd, Engine, Event, Status};
use bt_bridge::settings::{self, Settings};
use bt_bridge::state;
use crate::icon;
use crate::tray::{self, TrayMsg};
use eframe::egui::{self, ViewportCommand};

fn green() -> egui::Color32 {
    egui::Color32::from_rgb(46, 204, 113)
}

fn gray() -> egui::Color32 {
    egui::Color32::GRAY
}

/// Filled status dot drawn as a shape, so it does not depend on the font having "●".
fn dot(ui: &mut egui::Ui, color: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.5, color);
}

/// Hollow status ring drawn as a shape.
fn ring(ui: &mut egui::Ui, color: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
    ui.painter()
        .circle_stroke(rect.center(), 4.5, egui::Stroke::new(1.5, color));
}

fn short(s: &str) -> String {
    s.chars().take(46).collect()
}

/// The Bluetooth alias, or the hostname when the alias has no letters or digits.
fn display_alias(alias: &str, hostname: &str) -> String {
    if alias.chars().any(|c| c.is_alphanumeric()) {
        alias.to_string()
    } else {
        hostname.to_string()
    }
}

fn log_text(lines: &[String]) -> String {
    lines.join("\n")
}

fn push_capped(buf: &mut Vec<String>, line: String, cap: usize) {
    buf.push(line);
    if buf.len() > cap {
        let excess = buf.len() - cap;
        buf.drain(..excess);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Devices,
    Logs,
    BluetoothLog,
    Settings,
}

/// Device shown on the top line: the selected one, else the one just paired,
/// else the first connected.
fn pick_top_device<'a>(
    devices: &'a [DeviceInfo],
    selected: Option<&str>,
    last_paired: Option<&str>,
) -> Option<&'a DeviceInfo> {
    selected
        .and_then(|sel| devices.iter().find(|d| d.address == sel))
        .or_else(|| last_paired.and_then(|a| devices.iter().find(|d| d.address == a)))
        .or_else(|| devices.iter().find(|d| d.connected))
}

fn choice_label(choice: Option<&str>) -> String {
    match choice {
        None => "Automatic (system default)".to_string(),
        Some(s) => short(s),
    }
}

/// Read-only-looking log view with a Copy button. The text is rebuilt every
/// frame, so typed edits are discarded; select and Ctrl+C work as usual.
/// Returns true when Clear was pressed; the caller empties its own buffer.
fn text_tab(ui: &mut egui::Ui, id: &str, lines: &[String]) -> bool {
    let mut clear = false;
    ui.horizontal(|ui| {
        if ui.button("Copy").clicked() {
            ui.ctx().copy_text(log_text(lines));
        }
        if ui.button("Clear").clicked() {
            clear = true;
        }
    });
    let mut text = log_text(lines);
    egui::ScrollArea::vertical()
        .id_salt(id)
        .stick_to_bottom(true)
        .auto_shrink([false, false])
        .max_height(ui.available_height() - 4.0)
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut text)
                    .font(egui::TextStyle::Monospace)
                    .desired_width(f32::INFINITY),
            );
        });
    clear
}

struct Gui {
    engine: Engine,
    status: Option<Status>,
    hostname: String,
    tab: Tab,
    log: Vec<String>,
    bt_log: Vec<String>,
    sink_choice: Option<String>,
    tray_rx: Receiver<TrayMsg>,
    _tray: Option<tray::TrayHandle>,
    tray_ok: bool,
    settings: Settings,
    start_on_login: bool,
    /// Started with `--tray` (at login): hide the window once it exists.
    start_hidden: bool,
    reset_done: bool,
    quitting: bool,
    scanned: Vec<DeviceInfo>,
    scanning: bool,
    pair_prompt: Option<(String, u32)>,
    pair_note: Option<String>,
    pairing_addr: Option<String>,
    last_paired: Option<String>,
}

impl Gui {
    fn new(cc: &eframe::CreationContext<'_>, start_hidden: bool) -> Self {
        let (tray_tx, tray_rx) = mpsc::channel();
        let mut log = Vec::new();
        let (tray, tray_ok) = match tray::spawn(tray_tx, cc.egui_ctx.clone()) {
            Ok(h) => (Some(h), true),
            Err(e) => {
                log.push(format!("tray unavailable, closing the window will quit: {e:#}"));
                (None, false)
            }
        };
        Self {
            settings: settings::load(&state::config_home()),
            start_on_login: autostart::is_enabled(),
            start_hidden,
            engine: Engine::spawn(),
            status: None,
            hostname: std::fs::read_to_string("/etc/hostname")
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|_| "this laptop".to_string()),
            tab: Tab::Devices,
            log,
            bt_log: Vec::new(),
            sink_choice: None,
            tray_rx,
            _tray: tray,
            tray_ok,
            reset_done: false,
            quitting: false,
            scanned: Vec::new(),
            scanning: false,
            pair_prompt: None,
            pair_note: None,
            pairing_addr: None,
            last_paired: None,
        }
    }

    fn drain_events(&mut self) {
        for ev in self.engine.drain() {
            match ev {
                Event::Log(m) => push_capped(&mut self.log, m, 500),
                Event::BtLog(line) => push_capped(&mut self.bt_log, line, 1000),
                Event::Status(s) => self.status = Some(*s),
                Event::ResetDone => self.reset_done = true,
                Event::Scanned(list) => {
                    self.scanned = list;
                    self.scanning = false;
                }
                Event::PairRequest { device, passkey } => {
                    self.pair_prompt = Some((device, passkey));
                    self.pair_note = None;
                }
                Event::PairFinished(result) => {
                    self.pair_prompt = None;
                    let addr = self.pairing_addr.take();
                    self.pair_note = Some(match result {
                        Ok(()) => {
                            self.last_paired = addr;
                            "paired".to_string()
                        }
                        Err(e) => e,
                    });
                }
            }
        }
    }

    fn handle_tray(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.tray_rx.try_recv() {
            match msg {
                TrayMsg::Show => {
                    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }
                TrayMsg::Quit => self.begin_quit(),
            }
        }
    }

    /// Stops the relay and releases the phone; the window closes once that is done.
    fn begin_quit(&mut self) {
        self.quitting = true;
        self.sink_choice = None;
        self.engine.send(Cmd::ResetAll);
    }

    fn save_settings(&mut self) {
        if let Err(e) = settings::save(&state::config_home(), &self.settings) {
            push_capped(&mut self.log, format!("could not save settings: {e:#}"), 500);
        }
    }

    fn adapter_powered(&self) -> Option<bool> {
        self.status
            .as_ref()
            .and_then(|s| s.adapter.as_ref())
            .map(|a| a.powered)
    }

    fn selected(&self) -> Option<String> {
        self.status.as_ref().and_then(|s| s.selected.clone())
    }

    fn head(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.heading("BT Bridge");
            if let Some(a) = self.status.as_ref().and_then(|s| s.adapter.as_ref()) {
                ui.separator();
                ui.weak(format!(
                    "{} · {}",
                    display_alias(&a.alias, &self.hostname),
                    &a.address[..8.min(a.address.len())]
                ));
                if self.selected().is_some() {
                    dot(ui, green());
                    ui.colored_label(green(), "bridging");
                }
            }
            let powered = self.adapter_powered().unwrap_or(false);
            let discoverable = self
                .status
                .as_ref()
                .and_then(|s| s.adapter.as_ref())
                .map(|a| a.discoverable)
                .unwrap_or(false);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if discoverable {
                    if ui
                        .add_enabled(powered, egui::Button::new("Stop discoverable"))
                        .clicked()
                    {
                        self.engine.send(Cmd::StopDiscoverable);
                    }
                    dot(ui, green());
                    ui.colored_label(green(), "discoverable");
                } else if ui
                    .add_enabled(powered, egui::Button::new("Make discoverable (60 s)"))
                    .clicked()
                {
                    self.engine.send(Cmd::MakeDiscoverable {
                        secs: 60,
                        name: None,
                    });
                }
            });
        });
        ui.add_space(6.0);
    }

    fn body(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.tab, Tab::Devices, "Devices");
            ui.selectable_value(&mut self.tab, Tab::Logs, "Logs");
            ui.selectable_value(&mut self.tab, Tab::BluetoothLog, "Bluetooth Log");
            ui.selectable_value(&mut self.tab, Tab::Settings, "Settings");
        });
        ui.separator();
        match self.tab {
            Tab::Devices => {
                egui::ScrollArea::vertical()
                    .id_salt("devices")
                    .auto_shrink([false, false])
                    .show(ui, |ui| self.devices_tab(ui));
            }
            Tab::Logs => {
                if text_tab(ui, "logs", &self.log) {
                    self.log.clear();
                }
            }
            Tab::BluetoothLog => {
                if text_tab(ui, "bt-log", &self.bt_log) {
                    self.bt_log.clear();
                }
            }
            Tab::Settings => self.settings_tab(ui),
        }
    }

    fn settings_tab(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        let mut stay = self.settings.stay_in_tray;
        if ui
            .checkbox(&mut stay, "Stay in the tray when the window is closed")
            .changed()
        {
            self.settings.stay_in_tray = stay;
            self.save_settings();
        }
        if !self.tray_ok {
            ui.weak("No tray is available here, so closing the window quits the app.");
        }
        ui.add_space(12.0);

        let mut start = self.start_on_login;
        if ui
            .checkbox(&mut start, "Start BT Bridge when I log in")
            .changed()
        {
            match autostart::set_enabled(start) {
                Ok(()) => self.start_on_login = start,
                Err(e) => push_capped(&mut self.log, format!("could not change start at login: {e:#}"), 500),
            }
        }
        ui.weak("It opens in the tray, without showing the window.");
    }

    fn devices_tab(&mut self, ui: &mut egui::Ui) {
        if self.adapter_powered() == Some(false) {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.label("Bluetooth is off.");
                ui.add_space(8.0);
                if ui.button("Enable Bluetooth").clicked() {
                    self.engine.send(Cmd::PowerOn);
                }
            });
            return;
        }
        self.top_device_line(ui);
        self.relay_status(ui);
        ui.separator();
        self.paired_section(ui);
        ui.separator();
        self.scan_section(ui);
    }

    /// Every paired device, with a Connect button when it is not connected.
    fn paired_section(&mut self, ui: &mut egui::Ui) {
        let paired: Vec<DeviceInfo> = self
            .status
            .as_ref()
            .map(|s| s.devices.iter().filter(|d| d.paired).cloned().collect())
            .unwrap_or_default();
        ui.label(egui::RichText::new("Paired devices").strong());
        if paired.is_empty() {
            ui.weak("None yet. Pair a phone under New devices below.");
        }
        for d in &paired {
            ui.horizontal(|ui| {
                if d.connected {
                    dot(ui, green());
                    ui.label(&d.name);
                    ui.weak("connected");
                } else {
                    ring(ui, gray());
                    ui.label(&d.name);
                    ui.weak("not connected");
                }
                ui.weak(d.kind);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !d.connected && ui.button("Connect").clicked() {
                        self.engine.send(Cmd::Connect(d.address.clone()));
                    }
                });
            });
        }
        ui.add_space(8.0);
    }

    /// One line: the connected (or selected) phone. Click it to start or stop relaying.
    fn top_device_line(&mut self, ui: &mut egui::Ui) {
        let selected = self.selected();
        let top = self
            .status
            .as_ref()
            .and_then(|s| pick_top_device(&s.devices, selected.as_deref(), self.last_paired.as_deref()))
            .cloned();
        match top {
            Some(d) => {
                let is_sel = selected.as_deref() == Some(d.address.as_str());
                let state = if is_sel {
                    "relaying"
                } else if d.connected {
                    "connected"
                } else {
                    "not connected"
                };
                ui.horizontal(|ui| {
                    if d.connected {
                        dot(ui, green());
                    } else {
                        ring(ui, gray());
                    }
                    ui.label(&d.name);
                    ui.weak(state);
                    ui.weak(d.kind);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let mut on = is_sel;
                        if ui.checkbox(&mut on, "Bridge audio").changed() {
                            if on {
                                self.engine.send(Cmd::StartRelay {
                                    sink: self.sink_choice.clone(),
                                });
                                self.engine.send(Cmd::SelectDevice(Some(d.address.clone())));
                            } else {
                                self.engine.send(Cmd::SelectDevice(None));
                            }
                        }
                    });
                });
            }
            None => {
                ui.weak("No phone connected. Connect the phone to this laptop and it will appear here.");
            }
        }
        ui.add_space(8.0);
    }

    fn relay_status(&mut self, ui: &mut egui::Ui) {
        let selected = self.selected();
        ui.horizontal(|ui| {
            let mut choice = self.sink_choice.clone();
            egui::ComboBox::from_id_salt("sink-choice")
                .selected_text(choice_label(choice.as_deref()))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut choice, None, "Automatic (system default)");
                    if let Some(st) = &self.status {
                        for s in &st.sinks {
                            ui.selectable_value(&mut choice, Some(s.clone()), short(s));
                        }
                    }
                });
            if choice != self.sink_choice {
                self.sink_choice = choice;
                if selected.is_some() {
                    self.engine.send(Cmd::SetSink(self.sink_choice.clone()));
                }
            }
        });

        ui.horizontal(|ui| match &selected {
            Some(addr) => {
                let name = self
                    .status
                    .as_ref()
                    .and_then(|s| s.devices.iter().find(|d| d.address == *addr))
                    .map(|d| d.name.clone())
                    .unwrap_or_else(|| addr.clone());
                let streaming = self
                    .status
                    .as_ref()
                    .map(|s| s.phone_sources.iter().any(|src| source_matches_mac(src, addr)))
                    .unwrap_or(false);
                if streaming {
                    dot(ui, green());
                    ui.colored_label(green(), format!("streaming from {name}"));
                } else {
                    ring(ui, gray());
                    ui.colored_label(gray(), format!("waiting for audio from {name}"));
                }
                if let Some(t) = self.status.as_ref().and_then(|s| s.target.as_deref()) {
                    ui.separator();
                    ui.weak(format!("→ {}", short(t)));
                }
            }
            None => {
                ui.weak("Click the phone above to start relaying.");
            }
        });
        ui.add_space(8.0);
    }

    fn scan_section(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("New devices").strong());
            if self.scanning {
                if ui.button("Stop scan").clicked() {
                    self.engine.send(Cmd::StopScan);
                }
                ui.weak("scanning…");
            } else if ui.button("Scan for new devices").clicked() {
                self.scanning = true;
                self.scanned.clear();
                self.engine.send(Cmd::Scan);
            }
        });
        if let Some(note) = &self.pair_note {
            ui.weak(note);
        }
        if self.scanning {
            return;
        }
        let mut pair_addr = None;
        for d in &self.scanned {
            ui.horizontal(|ui| {
                let name = if d.name == d.address { "unnamed device" } else { d.name.as_str() };
                ui.label(name);
                ui.weak(&d.address);
                ui.weak(d.kind);
                if ui.button("Pair").clicked() {
                    pair_addr = Some(d.address.clone());
                }
            });
        }
        if let Some(addr) = pair_addr {
            self.pairing_addr = Some(addr.clone());
            self.pair_note = Some("pairing…".to_string());
            self.engine.send(Cmd::Pair(addr));
        }
    }

    fn pair_modal(&mut self, ui: &mut egui::Ui) {
        let Some((device, passkey)) = self.pair_prompt.clone() else {
            return;
        };
        let ctx = ui.ctx().clone();
        let mut answer: Option<bool> = None;
        egui::Window::new("Pair request")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(&ctx, |ui| {
                ui.label(format!("{device} wants to pair."));
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(format!("{passkey:06}"))
                        .size(28.0)
                        .strong(),
                );
                ui.label("Confirm the same code is shown on the phone.");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Accept").clicked() {
                        answer = Some(true);
                    }
                    if ui.button("Reject").clicked() {
                        answer = Some(false);
                    }
                });
            });
        if let Some(accept) = answer {
            self.engine.send(Cmd::PairReply(accept));
            self.pair_prompt = None;
            self.pair_note = Some(if accept { "confirming…" } else { "rejected" }.to_string());
        }
    }
}

impl eframe::App for Gui {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_events();
        self.handle_tray(ctx);
        if self.start_hidden {
            self.start_hidden = false;
            if self.tray_ok {
                ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            }
        }
        if self.quitting && self.reset_done {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        // Closing the window hides it to the tray when "stay in tray" is on,
        // otherwise quits. Without a tray, closing is the only way out.
        if !self.quitting
            && self.tray_ok
            && ctx.input(|i| i.viewport().close_requested())
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            if self.settings.stay_in_tray {
                ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            } else {
                self.begin_quit();
            }
        }
        ctx.request_repaint_after(Duration::from_millis(250));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::Panel::top("head").show(ui, |ui| self.head(ui));
        egui::CentralPanel::default().show(ui, |ui| self.body(ui));
        self.pair_modal(ui);
    }
}

/// Opens the window. `start_hidden` starts it in the tray instead.
pub fn run(start_hidden: bool) -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("BT Bridge")
            .with_icon(egui::IconData {
                rgba: icon::rgba(256),
                width: 256,
                height: 256,
            })
            .with_inner_size([520.0, 680.0])
            .with_min_inner_size([440.0, 520.0]),
        ..Default::default()
    };
    eframe::run_native(
        "BT Bridge",
        options,
        Box::new(move |cc| Ok(Box::new(Gui::new(cc, start_hidden)))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_text_joins_lines_with_newlines() {
        let lines = vec!["one".to_string(), "two".to_string()];
        assert_eq!(log_text(&lines), "one\ntwo");
    }

    #[test]
    fn log_text_is_empty_for_empty_log() {
        assert_eq!(log_text(&[]), "");
    }

    #[test]
    fn push_capped_keeps_only_the_newest_lines() {
        let mut buf = Vec::new();
        for s in ["a", "b", "c"] {
            push_capped(&mut buf, s.to_string(), 2);
        }
        assert_eq!(buf, vec!["b".to_string(), "c".to_string()]);
    }

    fn dev(addr: &str, connected: bool) -> DeviceInfo {
        DeviceInfo {
            address: addr.to_string(),
            name: addr.to_string(),
            paired: true,
            connected,
            trusted: true,
            kind: "-",
        }
    }

    #[test]
    fn prefers_the_selected_device() {
        let devs = vec![dev("AA", true), dev("BB", true)];
        assert_eq!(pick_top_device(&devs, Some("BB"), None).unwrap().address, "BB");
    }

    #[test]
    fn falls_back_to_first_connected_device() {
        let devs = vec![dev("AA", false), dev("BB", true)];
        assert_eq!(pick_top_device(&devs, None, None).unwrap().address, "BB");
    }

    #[test]
    fn none_when_nothing_is_connected() {
        let devs = vec![dev("AA", false)];
        assert!(pick_top_device(&devs, None, None).is_none());
    }
}

#[cfg(test)]
mod alias_tests {
    use super::*;

    #[test]
    fn keeps_a_readable_alias() {
        assert_eq!(display_alias("Office Hub", "lenovo"), "Office Hub");
    }

    #[test]
    fn falls_back_to_hostname_when_alias_is_only_symbols() {
        assert_eq!(display_alias("................", "lenovo"), "lenovo");
        assert_eq!(display_alias("", "lenovo"), "lenovo");
    }
}

#[cfg(test)]
mod last_paired_tests {
    use super::*;

    #[test]
    fn last_paired_device_is_shown_before_other_connected_devices() {
        let mut other = DeviceInfo {
            address: "AA".to_string(),
            name: "AA".to_string(),
            paired: true,
            connected: true,
            trusted: true,
            kind: "-",
        };
        let paired = DeviceInfo {
            address: "BB".to_string(),
            connected: false,
            ..other.clone()
        };
        other.address = "AA".to_string();
        let devs = vec![other, paired];
        assert_eq!(
            pick_top_device(&devs, None, Some("BB")).unwrap().address,
            "BB"
        );
    }
}
