//! "Start at login": an XDG autostart entry that runs `btroute --tray`, which
//! opens hidden in the tray.

use std::path::PathBuf;

use anyhow::{Context, Result};

/// Argument that makes the GUI start hidden in the tray.
pub const ARG_TRAY: &str = "--tray";

const DESKTOP_FILE: &str = "btroute.desktop";

/// Autostart entry file.
fn entry_path() -> PathBuf {
    crate::state::config_home()
        .join("autostart")
        .join(DESKTOP_FILE)
}

/// XDG autostart desktop entry that runs `exe --tray`.
pub fn desktop_entry(exe: &str) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=BT Bridge\n\
         Comment=Relay phone Bluetooth audio to this laptop\n\
         Exec=\"{exe}\" {ARG_TRAY}\n\
         Terminal=false\n\
         X-GNOME-Autostart-enabled=true\n"
    )
}

/// Whether the autostart entry exists.
pub fn is_enabled() -> bool {
    entry_path().is_file()
}

/// Adds or removes the autostart entry for the current executable.
pub fn set_enabled(on: bool) -> Result<()> {
    let path = entry_path();
    if !on {
        if path.exists() {
            std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
        }
        return Ok(());
    }
    let exe = std::env::current_exe().context("finding the app's executable path")?;
    let exe = exe.to_string_lossy();
    let contents = desktop_entry(&exe);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, contents).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_entry_runs_app_hidden_in_tray() {
        let text = desktop_entry("/opt/btroute/btroute");
        assert!(text.contains("Exec=\"/opt/btroute/btroute\" --tray\n"));
        assert!(text.starts_with("[Desktop Entry]\n"));
    }
}
