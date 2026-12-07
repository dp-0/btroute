//! System tray icon. Runs alongside the window and reports user choices to it
//! over a channel. Linux uses StatusNotifierItem (ksni); macOS uses a status
//! item (tray-icon). Both produce the same `TrayMsg`s and show `icon::rgba`.

pub const MENU_SHOW: &str = "Show window";
pub const MENU_QUIT: &str = "Quit";

/// Icon size in pixels for the tray.
const TRAY_ICON_SIZE: u32 = 22;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayMsg {
    Show,
    Quit,
}

#[cfg(target_os = "linux")]
mod linux {
    use std::sync::mpsc::Sender;

    use eframe::egui;
    use ksni::blocking::{Handle, TrayMethods};
    use ksni::menu::StandardItem;
    use ksni::{Icon, MenuItem, Tray};

    use super::{TrayMsg, MENU_QUIT, MENU_SHOW, TRAY_ICON_SIZE};
    use crate::icon;

    pub type TrayHandle = Handle<BtRouteTray>;

    pub struct BtRouteTray {
        tx: Sender<TrayMsg>,
        ctx: egui::Context,
    }

    impl BtRouteTray {
        fn send(&self, msg: TrayMsg) {
            let _ = self.tx.send(msg);
            self.ctx.request_repaint();
        }
    }

    impl Tray for BtRouteTray {
        fn id(&self) -> String {
            "btroute".into()
        }

        fn title(&self) -> String {
            "BT Bridge".into()
        }

        fn icon_pixmap(&self) -> Vec<Icon> {
            // StatusNotifierItem wants ARGB32; the shared icon is RGBA8.
            let data = icon::rgba(TRAY_ICON_SIZE)
                .chunks_exact(4)
                .flat_map(|p| [p[3], p[0], p[1], p[2]])
                .collect();
            vec![Icon {
                width: TRAY_ICON_SIZE as i32,
                height: TRAY_ICON_SIZE as i32,
                data,
            }]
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
        Ok(BtRouteTray { tx, ctx }.spawn()?)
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

    use super::{TrayMsg, MENU_QUIT, MENU_SHOW, TRAY_ICON_SIZE};
    use crate::icon;

    pub type TrayHandle = TrayIcon;

    /// Creates the status item. Must run on the main thread (it does: the window
    /// is created in `run_native`). Keep the returned handle alive.
    pub fn spawn(tx: Sender<TrayMsg>, ctx: egui::Context) -> anyhow::Result<TrayHandle> {
        let show = MenuItem::new(MENU_SHOW, true, None);
        let quit = MenuItem::new(MENU_QUIT, true, None);
        let menu = Menu::new();
        menu.append(&show)?;
        menu.append(&quit)?;
        let (show_id, quit_id) = (show.id().clone(), quit.id().clone());

        let icon = Icon::from_rgba(icon::rgba(TRAY_ICON_SIZE), TRAY_ICON_SIZE, TRAY_ICON_SIZE)?;
        let tray = TrayIconBuilder::new()
            .with_tooltip("BT Bridge")
            .with_menu(Box::new(menu))
            .with_icon(icon)
            .build()?;

        // Menu and click events arrive on global channels; forward them to the window.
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
}
