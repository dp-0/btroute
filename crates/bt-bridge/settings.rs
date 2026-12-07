//! User preferences, stored in `$XDG_CONFIG_HOME/bt-bridge/settings.conf` as
//! `key=value` lines. "Start at login" is not stored here: the autostart entry
//! itself is the source of truth (see `autostart.rs`).

use std::path::{Path, PathBuf};

use anyhow::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// Closing the window hides it to the tray instead of quitting.
    pub stay_in_tray: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { stay_in_tray: true }
    }
}

pub fn format(s: &Settings) -> String {
    format!("stay_in_tray={}\n", s.stay_in_tray)
}

/// Unknown keys are ignored; missing keys keep their default.
pub fn parse(text: &str) -> Settings {
    let mut s = Settings::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let on = value.trim() == "true";
        if key.trim() == "stay_in_tray" {
            s.stay_in_tray = on;
        }
    }
    s
}

pub fn state_path(config_home: &Path) -> PathBuf {
    config_home.join("bt-bridge").join("settings.conf")
}

pub fn save(config_home: &Path, s: &Settings) -> Result<()> {
    let path = state_path(config_home);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, format(s))?;
    Ok(())
}

pub fn load(config_home: &Path) -> Settings {
    std::fs::read_to_string(state_path(config_home))
        .map(|t| parse(&t))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        for stay in [true, false] {
            let s = Settings { stay_in_tray: stay };
            assert_eq!(parse(&format(&s)), s);
        }
    }

    #[test]
    fn missing_file_uses_defaults() {
        assert_eq!(parse(""), Settings::default());
        assert!(Settings::default().stay_in_tray);
    }

    #[test]
    fn unknown_keys_are_ignored() {
        assert_eq!(
            parse("something=true\nstay_in_tray=false\n"),
            Settings { stay_in_tray: false }
        );
    }
}
