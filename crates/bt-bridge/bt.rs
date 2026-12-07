use anyhow::Result;
use bluer::{Adapter, Session};

pub struct Bt {
    pub adapter: Adapter,
    pub session: Session,
}

pub async fn open() -> Result<Bt> {
    let session = Session::new().await?;
    let adapter = session.default_adapter().await?;
    Ok(Bt {
        adapter,
        session,
    })
}

#[derive(Clone, Debug)]
pub struct DeviceInfo {
    pub address: String,
    pub name: String,
    pub paired: bool,
    pub connected: bool,
    pub trusted: bool,
    pub kind: &'static str,
}

const A2DP_SOURCE: &str = "0000110a-0000-1000-8000-00805f9b34fb";
const A2DP_SINK: &str = "0000110b-0000-1000-8000-00805f9b34fb";

fn classify(uuids: impl IntoIterator<Item = String>) -> &'static str {
    let mut source = false;
    let mut sink = false;
    for u in uuids {
        let u = u.to_lowercase();
        if u == A2DP_SOURCE {
            source = true;
        } else if u == A2DP_SINK {
            sink = true;
        }
    }
    match (source, sink) {
        (true, false) => "audio source (phone-like)",
        (false, true) => "audio output (headphones/speaker)",
        (true, true) => "audio source+output",
        (false, false) => "-",
    }
}

pub async fn devices(bt: &Bt) -> Result<Vec<DeviceInfo>> {
    let mut out = Vec::new();
    for addr in bt.adapter.device_addresses().await? {
        let dev = bt.adapter.device(addr)?;
        let name = dev.name().await?.unwrap_or_default();
        let name = if name.is_empty() {
            dev.alias().await.unwrap_or_else(|_| addr.to_string())
        } else {
            name
        };
        let uuids = dev
            .uuids()
            .await?
            .unwrap_or_default()
            .into_iter()
            .map(|u| u.to_string())
            .collect::<Vec<_>>();
        out.push(DeviceInfo {
            address: addr.to_string(),
            name,
            paired: dev.is_paired().await?,
            connected: dev.is_connected().await?,
            trusted: dev.is_trusted().await?,
            kind: classify(uuids),
        });
    }
    out.sort_by(|a, b| b.connected.cmp(&a.connected).then(a.name.cmp(&b.name)));
    Ok(out)
}

pub async fn set_powered(bt: &Bt, on: bool) -> Result<()> {
    bt.adapter.set_powered(on).await?;
    Ok(())
}

/// Disconnects the phone entirely, which closes its audio stream and drops the
/// speaker link PipeWire created for it.
pub async fn disconnect(bt: &Bt, address: &str) -> Result<()> {
    let addr: bluer::Address = address.parse()?;
    let dev = bt.adapter.device(addr)?;
    if dev.is_connected().await? {
        dev.disconnect().await?;
    }
    Ok(())
}

/// Connects or disconnects the phone's A2DP source profile. While it is
/// connected the phone treats this laptop as its audio output and streams to it.
pub async fn set_phone_audio(bt: &Bt, address: &str, on: bool) -> Result<()> {
    let addr: bluer::Address = address.parse()?;
    let dev = bt.adapter.device(addr)?;
    let uuid: bluer::Uuid = A2DP_SOURCE.parse()?;
    if on {
        dev.connect_profile(&uuid).await?;
    } else {
        dev.disconnect_profile(&uuid).await?;
    }
    Ok(())
}

pub async fn set_discoverable(bt: &Bt, on: bool) -> Result<()> {
    bt.adapter.set_discoverable(on).await?;
    Ok(())
}

pub async fn connect(bt: &Bt, address: &str) -> Result<()> {
    let addr: bluer::Address = address.parse()?;
    let dev = bt.adapter.device(addr)?;
    if !dev.is_connected().await? {
        dev.connect().await?;
    }
    Ok(())
}

pub async fn prepare(bt: &Bt, name: Option<String>, discoverable_secs: u32) -> Result<()> {
    bt.adapter.set_powered(true).await?;
    bt.adapter.set_pairable(true).await?;
    bt.adapter.set_discoverable(true).await?;
    bt.adapter
        .set_discoverable_timeout(discoverable_secs)
        .await?;
    if let Some(name) = name {
        bt.adapter.set_alias(name).await?;
    }
    Ok(())
}

#[derive(Debug)]
pub struct PairPrompt {
    pub device: String,
    pub passkey: u32,
    pub reply: tokio::sync::oneshot::Sender<bool>,
}

pub fn pair_outcome(reply: Option<bool>) -> Result<(), &'static str> {
    match reply {
        Some(true) => Ok(()),
        Some(false) => Err("pairing rejected"),
        None => Err("pairing cancelled"),
    }
}

pub async fn pair(bt: &Bt, address: &str) -> Result<()> {
    let addr: bluer::Address = address.parse()?;
    let dev = bt.adapter.device(addr)?;
    dev.pair().await?;
    dev.set_trusted(true).await?;
    Ok(())
}

/// Discovers for up to `secs` seconds, or until `stop` fires, then returns the
/// unpaired devices seen so far.
pub async fn scan(
    bt: &Bt,
    secs: u64,
    stop: tokio::sync::oneshot::Receiver<()>,
) -> Result<Vec<DeviceInfo>> {
    use futures::StreamExt;
    let mut events = Box::pin(bt.adapter.discover_devices().await?);
    let deadline = tokio::time::sleep(std::time::Duration::from_secs(secs));
    tokio::pin!(deadline);
    tokio::pin!(stop);
    loop {
        tokio::select! {
            _ = &mut deadline => break,
            _ = &mut stop => break,
            ev = events.next() => {
                if ev.is_none() {
                    break;
                }
            }
        }
    }
    drop(events);
    Ok(devices(bt)
        .await?
        .into_iter()
        .filter(|d| !d.paired)
        .collect())
}

pub async fn register_pairing_agent(
    bt: &Bt,
    tx: tokio::sync::mpsc::UnboundedSender<PairPrompt>,
) -> Result<bluer::agent::AgentHandle> {
    let agent = bluer::agent::Agent {
        request_default: true,
        request_confirmation: Some(Box::new(move |req| {
            let tx = tx.clone();
            Box::pin(async move {
                let (reply, answer) = tokio::sync::oneshot::channel();
                tx.send(PairPrompt {
                    device: req.device.to_string(),
                    passkey: req.passkey,
                    reply,
                })
                .map_err(|_| bluer::agent::ReqError::Canceled)?;
                match pair_outcome(answer.await.ok()) {
                    Ok(()) => Ok(()),
                    Err("pairing rejected") => Err(bluer::agent::ReqError::Rejected),
                    Err(_) => Err(bluer::agent::ReqError::Canceled),
                }
            })
        })),
        ..Default::default()
    };
    Ok(bt.session.register_agent(agent).await?)
}

#[derive(Clone, Debug)]
pub struct AdapterState {
    pub address: String,
    pub alias: String,
    pub powered: bool,
    pub discoverable: bool,
    pub pairable: bool,
}

pub async fn adapter_state(bt: &Bt) -> Result<AdapterState> {
    Ok(AdapterState {
        address: bt.adapter.address().await?.to_string(),
        alias: bt.adapter.alias().await?,
        powered: bt.adapter.is_powered().await?,
        discoverable: bt.adapter.is_discoverable().await?,
        pairable: bt.adapter.is_pairable().await?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepted_pairing_succeeds() {
        assert!(pair_outcome(Some(true)).is_ok());
    }

    #[test]
    fn rejected_pairing_fails() {
        assert_eq!(pair_outcome(Some(false)), Err("pairing rejected"));
    }

    #[test]
    fn unanswered_pairing_is_cancelled() {
        assert_eq!(pair_outcome(None), Err("pairing cancelled"));
    }
}
