//! Which phone is bridged and to which output. Stored on disk so the app can
//! roll it back. One line per bridged phone: `ADDRESS<TAB>SINK` (SINK may be empty).

use std::path::{Path, PathBuf};

use anyhow::Result;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub address: String,
    pub sink: Option<String>,
}

pub fn format(entries: &[Entry]) -> String {
    entries
        .iter()
        .map(|e| format!("{}\t{}\n", e.address, e.sink.as_deref().unwrap_or("")))
        .collect()
}

pub fn parse(text: &str) -> Vec<Entry> {
    text.lines()
        .filter_map(|line| {
            let (address, sink) = line.split_once('\t')?;
            Some(Entry {
                address: address.to_string(),
                sink: (!sink.is_empty()).then(|| sink.to_string()),
            })
        })
        .collect()
}

/// `$XDG_CONFIG_HOME`, falling back to `$HOME/.config`.
pub fn config_home() -> PathBuf {
    match std::env::var_os("XDG_CONFIG_HOME") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"),
    }
}

pub fn state_path(config_home: &Path) -> PathBuf {
    config_home.join("bt-bridge").join("bridged.tsv")
}

pub fn save(config_home: &Path, entries: &[Entry]) -> Result<()> {
    let path = state_path(config_home);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, format(entries))?;
    Ok(())
}

pub fn load(config_home: &Path) -> Vec<Entry> {
    std::fs::read_to_string(state_path(config_home))
        .map(|t| parse(&t))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_bridged_device_and_output() {
        let entries = vec![Entry {
            address: "2C:BE:EB:8C:6E:82".to_string(),
            sink: Some("alsa_output.pci-0000_00_1f.3.analog-stereo".to_string()),
        }];
        assert_eq!(parse(&format(&entries)), entries);
    }

    #[test]
    fn empty_file_means_nothing_bridged() {
        assert!(parse("").is_empty());
    }
}
