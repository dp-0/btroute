use std::collections::HashSet;
use std::time::Duration;

use anyhow::Result;

use bt_bridge::audio::{AudioState, Loopbacks};
use bt_bridge::bt;

/// Routes phone audio to the output until Ctrl-C.
///
/// With `phone`, only that phone is relayed. Its audio profile is connected
/// at start and released on exit, so the phone stops streaming here.
/// Without it, every connected phone's stream is relayed.
pub async fn run(
    sink: Option<String>,
    poll_ms: u64,
    dry_run: bool,
    phone: Option<String>,
) -> Result<()> {
    let bt = match bt::open().await {
        Ok(bt) => Some(bt),
        Err(e) => {
            eprintln!("[relay] bluetooth unavailable ({e:#}); running in audio-only mode");
            None
        }
    };

    if let Some(b) = bt.as_ref() {
        if let Ok(state) = bt::adapter_state(b).await {
            println!("[relay] adapter {} ({})", state.address, state.alias);
        }
    }
    if let (Some(b), Some(addr)) = (bt.as_ref(), phone.as_deref()) {
        if let Err(e) = bt::connect(b, addr).await {
            println!("[relay] connect {addr} failed: {e:#}");
        }
        match bt::set_phone_audio(b, addr, true).await {
            Ok(()) => println!("[relay] phone audio to laptop on ({addr})"),
            Err(e) => println!("[relay] could not turn on phone audio {addr}: {e:#}"),
        }
    }
    match &sink {
        Some(s) => println!("[relay] output pinned to {s}"),
        None => println!("[relay] output follows the system default sink"),
    }
    match phone.as_deref() {
        Some(addr) => println!("[relay] relaying only {addr}"),
        None => println!("[relay] relaying every connected phone"),
    }
    if dry_run {
        println!("[relay] dry run: nothing will be linked");
    }
    println!("[relay] watching for phone audio — Ctrl-C to stop");

    let mut links = Loopbacks::default();
    let mut interval = tokio::time::interval(Duration::from_millis(poll_ms.max(100)));
    let mut shutdown = Box::pin(tokio::signal::ctrl_c());
    let mut known: Option<HashSet<String>> = None;
    let mut n: u64 = 0;

    loop {
        tokio::select! {
            _ = interval.tick() => {
                n += 1;
                if let Err(e) = tick(
                    bt.as_ref(),
                    &mut links,
                    sink.as_deref(),
                    phone.as_deref(),
                    dry_run,
                    n.is_multiple_of(10),
                    &mut known,
                ).await {
                    eprintln!("[relay] {e:#}");
                }
            }
            res = &mut shutdown => {
                let _ = res;
                println!();
                break;
            }
        }
    }

    for m in links.shutdown().await {
        println!("[relay] {m}");
    }
    if let (Some(b), Some(addr)) = (bt.as_ref(), phone.as_deref()) {
        match bt::set_phone_audio(b, addr, false).await {
            Ok(()) => println!("[relay] phone audio to laptop off ({addr})"),
            Err(e) => println!("[relay] could not turn off phone audio {addr}: {e:#}"),
        }
    }
    println!("[relay] stopped");
    Ok(())
}

async fn tick(
    bt: Option<&bt::Bt>,
    links: &mut Loopbacks,
    sink: Option<&str>,
    phone: Option<&str>,
    dry_run: bool,
    refresh_devices: bool,
    known: &mut Option<HashSet<String>>,
) -> Result<()> {
    let state = AudioState::query().await?;
    let sources = match phone {
        Some(addr) => state.phone_sources_for(addr),
        None => state.phone_sources(),
    };
    let target = state.pick_target(sink)?;
    for m in links.sync(&sources, &target, dry_run).await? {
        println!("[relay] {m}");
    }

    if refresh_devices {
        if let Some(bt) = bt {
            let current: HashSet<String> = bt::devices(bt)
                .await?
                .into_iter()
                .filter(|d| d.connected)
                .map(|d| format!("{} {}", d.address, d.name))
                .collect();
            if let Some(prev) = known {
                for gone in prev.difference(&current) {
                    println!("[bt] disconnected: {gone}");
                }
                for added in current.difference(prev) {
                    println!("[bt] connected: {added}");
                }
            }
            *known = Some(current);
        }
    }
    Ok(())
}
