//! "Start at login". Linux: an XDG autostart entry. macOS: a LaunchAgent.
//! Both start `bridge --tray`, which opens hidden in the tray.

use std::path::PathBuf;

use anyhow::{Context, Result};

/// Argument that makes the GUI start hidden in the tray.
pub const ARG_TRAY: &str = "--tray";

const DESKTOP_FILE: &str = "bt-bridge.desktop";
const LAUNCH_AGENT_LABEL: &str = "com.btbridge.gui";

/// Autostart entry file for this platform (may be unused on others).
fn entry_path() -> PathBuf {
    if cfg!(target_os = "macos") {
        home()
            .join("Library/LaunchAgents")
            .join(format!("{LAUNCH_AGENT_LABEL}.plist"))
    } else {
        crate::state::config_home()
            .join("autostart")
            .join(DESKTOP_FILE)
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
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

/// LaunchAgent property list that runs `exe --tray` at login.
pub fn launch_agent_plist(exe: &str) -> String {
    let exe = xml_escape(exe);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \t<key>Label</key>\n\
         \t<string>{LAUNCH_AGENT_LABEL}</string>\n\
         \t<key>ProgramArguments</key>\n\
         \t<array>\n\
         \t\t<string>{exe}</string>\n\
         \t\t<string>{ARG_TRAY}</string>\n\
         \t</array>\n\
         \t<key>RunAtLoad</key>\n\
         \t<true/>\n\
         </dict>\n\
         </plist>\n"
    )
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Whether the autostart entry exists.
pub fn is_enabled() -> bool {
    entry_path().is_file()
}

/// Adds or removes the autostart entry for the current executable.
pub fn set_enabled(on: bool) -> Result<()> {
    if !cfg!(any(target_os = "linux", target_os = "macos")) {
        anyhow::bail!("start at login is only supported on Linux and macOS");
    }
    let path = entry_path();
    if !on {
        if path.exists() {
            std::fs::remove_file(&path)
                .with_context(|| format!("removing {}", path.display()))?;
        }
        return Ok(());
    }
    let exe = std::env::current_exe().context("finding the app's executable path")?;
    let exe = exe.to_string_lossy();
    let contents = if cfg!(target_os = "macos") {
        launch_agent_plist(&exe)
    } else {
        desktop_entry(&exe)
    };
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
        let text = desktop_entry("/opt/bt bridge/bridge");
        assert!(text.contains("Exec=\"/opt/bt bridge/bridge\" --tray\n"));
        assert!(text.starts_with("[Desktop Entry]\n"));
    }

    #[test]
    fn plist_runs_app_hidden_in_tray_and_escapes_path() {
        let text = launch_agent_plist("/Users/a&b/bridge");
        assert!(text.contains("<string>/Users/a&amp;b/bridge</string>"));
        assert!(text.contains("<string>--tray</string>"));
        assert!(text.contains("<key>RunAtLoad</key>"));
    }
}
