use std::collections::HashMap;

use anyhow::{Context, Result};
use tokio::process::{Child, Command};

pub const SOURCE_PREFIX: &str = "bluez_input.";
pub const SINK_PREFIX: &str = "bluez_output.";
const LOOPBACK_PREFIX: &str = "bridge-relay-";

async fn pactl(args: &[&str]) -> Result<String> {
    let out = Command::new("pactl")
        .args(args)
        .output()
        .await
        .with_context(|| format!("running pactl {:?}", args))?;
    if !out.status.success() {
        anyhow::bail!(
            "pactl {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub struct AudioState {
    pub sources: Vec<String>,
    pub sinks: Vec<String>,
    pub default_sink: Option<String>,
}

impl AudioState {
    pub async fn query() -> Result<Self> {
        let sources = short_list(&pactl(&["list", "short", "sources"]).await?)?;
        let sinks = short_list(&pactl(&["list", "short", "sinks"]).await?)?;
        let default_sink = match pactl(&["get-default-sink"]).await {
            Ok(name) => Some(name.trim().to_string()).filter(|n| !n.is_empty()),
            Err(_) => pactl(&["info"]).await.ok().and_then(|info| {
                info.lines()
                    .find_map(|l| l.strip_prefix("Default Sink:"))
                    .map(|v| v.trim().to_string())
            }),
        };
        Ok(Self {
            sources,
            sinks,
            default_sink,
        })
    }

    pub fn phone_sources(&self) -> Vec<String> {
        self.sources
            .iter()
            .filter(|s| s.starts_with(SOURCE_PREFIX))
            .cloned()
            .collect()
    }

    pub fn phone_sources_for(&self, addr: &str) -> Vec<String> {
        self.sources
            .iter()
            .filter(|s| source_matches_mac(s, addr))
            .cloned()
            .collect()
    }

    pub fn pick_target(&self, preferred: Option<&str>) -> Result<String> {
        if let Some(name) = preferred {
            if self.sinks.iter().any(|s| s == name) {
                return Ok(name.to_string());
            }
            anyhow::bail!(
                "requested sink {name:?} not found; available: {}",
                self.sinks.join(", ")
            );
        }
        if let Some(d) = &self.default_sink {
            return Ok(d.clone());
        }
        self.sinks
            .first()
            .cloned()
            .context("no audio sinks available")
    }
}

fn short_list(out: &str) -> Result<Vec<String>> {
    Ok(out
        .lines()
        .filter_map(|l| l.split_whitespace().nth(1))
        .map(str::to_string)
        .collect())
}

pub async fn active_loopback_nodes() -> Result<Vec<String>> {
    let out = Command::new("pw-cli")
        .args(["ls", "Node"])
        .output()
        .await
        .context("running pw-cli")?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut nodes: Vec<String> = text
        .lines()
        .filter_map(|l| l.trim().strip_prefix("node.name = \""))
        .filter_map(|v| v.strip_suffix('"'))
        .filter(|v| v.starts_with(LOOPBACK_PREFIX))
        .map(str::to_string)
        .collect();
    nodes.sort();
    Ok(nodes)
}

fn node_name(source: &str) -> String {
    let safe: String = source
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    format!("{LOOPBACK_PREFIX}{safe}")
}

struct Link {
    target: String,
    child: Option<Child>,
}

#[derive(Default)]
pub struct Loopbacks {
    links: HashMap<String, Link>,
}

impl Loopbacks {
    pub async fn sync(
        &mut self,
        sources: &[String],
        target: &str,
        dry_run: bool,
    ) -> Result<Vec<String>> {
        let mut msgs = Vec::new();
        let stale: Vec<String> = self
            .links
            .iter()
            .filter(|(src, link)| !sources.contains(src) || link.target != target)
            .map(|(src, _)| src.clone())
            .collect();
        for src in stale {
            msgs.extend(self.stop(&src).await);
        }

        for src in sources {
            if self.links.contains_key(src) {
                continue;
            }
            if dry_run {
                msgs.push(format!("would link {src} -> {target}"));
                self.links.insert(
                    src.clone(),
                    Link {
                        target: target.to_string(),
                        child: None,
                    },
                );
                continue;
            }
            let mut cmd = Command::new("pw-loopback");
            cmd.arg("-n")
                .arg(node_name(src))
                .arg("-C")
                .arg(src)
                .arg("-P")
                .arg(target)
                .kill_on_drop(true);
            #[cfg(target_os = "linux")]
            unsafe {
                cmd.pre_exec(|| {
                    // die together with the bridge process
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            let child = cmd
                .spawn()
                .with_context(|| format!("starting pw-loopback for {src}"))?;
            msgs.push(format!("linked {src} -> {target}"));
            self.links.insert(
                src.clone(),
                Link {
                    target: target.to_string(),
                    child: Some(child),
                },
            );
        }
        Ok(msgs)
    }

    async fn stop(&mut self, source: &str) -> Vec<String> {
        let mut msgs = Vec::new();
        if let Some(link) = self.links.remove(source) {
            msgs.push(format!("unlinked {source} -> {}", link.target));
            if let Some(mut child) = link.child {
                let _ = child.start_kill();
                let _ = child.wait().await;
            }
        }
        msgs
    }

    pub async fn shutdown(&mut self) -> Vec<String> {
        let sources: Vec<String> = self.links.keys().cloned().collect();
        let mut msgs = Vec::new();
        for src in sources {
            msgs.extend(self.stop(&src).await);
        }
        msgs
    }
}

/// BlueZ/PipeWire node names use the MAC with underscores, uppercase.
pub fn mac_key(addr: &str) -> String {
    addr.to_uppercase().replace(':', "_")
}

pub fn source_matches_mac(source: &str, addr: &str) -> bool {
    source.starts_with(SOURCE_PREFIX) && source.contains(&mac_key(addr))
}

pub fn describe(name: &str) -> &'static str {
    if name.starts_with(SOURCE_PREFIX) {
        "phone audio in"
    } else if name.starts_with(SINK_PREFIX) {
        "bluetooth out"
    } else if name.starts_with("alsa_output") {
        "wired/speaker out"
    } else if name.ends_with(".monitor") {
        "monitor"
    } else {
        ""
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_key_uses_underscores_and_uppercase() {
        assert_eq!(mac_key("b8:1e:a4:85:c7:20"), "B8_1E_A4_85_C7_20");
    }

    #[test]
    fn matches_only_the_selected_phone() {
        let src = "bluez_input.B8_1E_A4_85_C7_20.1";
        assert!(source_matches_mac(src, "B8:1E:A4:85:C7:20"));
        assert!(!source_matches_mac(src, "AA:BB:CC:DD:EE:FF"));
    }

    #[test]
    fn ignores_non_bluez_sources() {
        assert!(!source_matches_mac(
            "alsa_input.pci-0000_00_1f.3.analog-stereo",
            "B8:1E:A4:85:C7:20"
        ));
    }
}
