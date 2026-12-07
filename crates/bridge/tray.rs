//! System tray icon. Runs alongside the GUI and reports user choices to it over
//! a channel. Linux uses StatusNotifierItem (ksni); macOS uses a status item
//! (tray-icon). Both produce the same `TrayMsg`s.

pub const MENU_SHOW: &str = "Show window";
pub const MENU_QUIT: &str = "Quit";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayMsg {
    Show,
    Quit,
}

/// Blue dot, RGBA8 bytes (macOS status item). `size` is in pixels.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn circle_rgba(size: u32) -> Vec<u8> {
    let c = size as f32 / 2.0;
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 + 0.5 - c;
            let dy = y as f32 + 0.5 - c;
            if dx * dx + dy * dy <= c * c {
                data.extend_from_slice(&[52, 152, 219, 255]);
            } else {
                data.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
    data
}

#[cfg(target_os = "linux")]
mod linux {
    use std::sync::mpsc::Sender;

    use eframe::egui;
    use ksni::blocking::{Handle, TrayMethods};
    use ksni::menu::StandardItem;
    use ksni::{Icon, MenuItem, Tray};

    use super::{TrayMsg, MENU_QUIT, MENU_SHOW};

    pub type TrayHandle = Handle<BridgeTray>;

    pub struct BridgeTray {
        tx: Sender<TrayMsg>,
        ctx: egui::Context,
    }

    impl BridgeTray {
        fn send(&self, msg: TrayMsg) {
            let _ = self.tx.send(msg);
            self.ctx.request_repaint();
        }
    }

    impl Tray for BridgeTray {
        fn id(&self) -> String {
            "bt-bridge".into()
        }

        fn title(&self) -> String {
            "BT Bridge".into()
        }

        fn icon_pixmap(&self) -> Vec<Icon> {
            vec![circle_icon(22)]
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            self.send(TrayMsg::Show);
        }

        fn menu(&self) -> Vec<MenuItem<Self>> {
            vec![
                StandardItem {
                    label: MENU_SHOW.into(),
                    activate: Box::new(|t: &mut Self| t.send(TrayMsg::Show)),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: MENU_QUIT.into(),
                    activate: Box::new(|t: &mut Self| t.send(TrayMsg::Quit)),
                    ..Default::default()
                }
                .into(),
            ]
        }
    }

    /// Starts the tray. Keep the returned handle alive: dropping it removes the icon.
    pub fn spawn(tx: Sender<TrayMsg>, ctx: egui::Context) -> anyhow::Result<TrayHandle> {
        Ok(BridgeTray { tx, ctx }.spawn()?)
    }

    /// Filled blue circle, ARGB32 as the StatusNotifierItem spec requires.
    fn circle_icon(size: i32) -> Icon {
        let c = size as f32 / 2.0;
        let mut data = Vec::with_capacity((size * size * 4) as usize);
        for y in 0..size {
            for x in 0..size {
                let dx = x as f32 + 0.5 - c;
                let dy = y as f32 + 0.5 - c;
                if dx * dx + dy * dy <= c * c {
                    data.extend_from_slice(&[255, 52, 152, 219]);
                } else {
                    data.extend_from_slice(&[0, 0, 0, 0]);
                }
            }
        }
        Icon {
            width: size,
            height: size,
            data,
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux::{spawn, TrayHandle};

#[cfg(target_os = "macos")]
mod macos {
    use std::sync::mpsc::Sender;
    use std::time::Duration;

    use eframe::egui;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

    use super::{circle_rgba, TrayMsg, MENU_QUIT, MENU_SHOW};

    pub type TrayHandle = TrayIcon;

    /// Creates the status item. Must run on the main thread (it does: the GUI
    /// is created in `run_native`). Keep the returned handle alive.
    pub fn spawn(tx: Sender<TrayMsg>, ctx: egui::Context) -> anyhow::Result<TrayHandle> {
        let show = MenuItem::new(MENU_SHOW, true, None);
        let quit = MenuItem::new(MENU_QUIT, true, None);
        let menu = Menu::new();
        menu.append(&show)?;
        menu.append(&quit)?;
        let (show_id, quit_id) = (show.id().clone(), quit.id().clone());

        let icon = Icon::from_rgba(circle_rgba(22), 22, 22)?;
        let tray = TrayIconBuilder::new()
            .with_tooltip("BT Bridge")
            .with_menu(Box::new(menu))
            .with_icon(icon)
            .build()?;

        // Menu and click events arrive on global channels; forward them to the GUI.
        std::thread::spawn(move || loop {
            while let Ok(ev) = MenuEvent::receiver().try_recv() {
                let msg = if ev.id == show_id {
                    Some(TrayMsg::Show)
                } else if ev.id == quit_id {
                    Some(TrayMsg::Quit)
                } else {
                    None
                };
                if let Some(msg) = msg {
                    let _ = tx.send(msg);
                    ctx.request_repaint();
                }
            }
            while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = ev
                {
                    let _ = tx.send(TrayMsg::Show);
                    ctx.request_repaint();
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        });

        Ok(tray)
    }
}

#[cfg(target_os = "macos")]
pub use macos::{spawn, TrayHandle};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_labels_are_stable() {
        assert_eq!(MENU_SHOW, "Show window");
        assert_eq!(MENU_QUIT, "Quit");
    }

    #[test]
    fn circle_rgba_has_four_bytes_per_pixel() {
        assert_eq!(circle_rgba(8).len(), 8 * 8 * 4);
    }
}
