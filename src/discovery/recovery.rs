//! A neighbor entry is a local hint, never authorization to change a printer's address.
use super::{NetworkInterface, is_lan_ip, native};
use crate::i18n::t;
use crate::state::{LocalPrinterId, PrinterState};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

pub(crate) type Fingerprint = [u8; 32];

#[derive(Clone, Default)]
pub(crate) struct LanPeer(Arc<OnceLock<Fingerprint>>);

impl std::fmt::Debug for LanPeer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LanPeer")
    }
}

impl LanPeer {
    pub(crate) fn remember(&self, fingerprint: Fingerprint) {
        let _ = self.0.set(fingerprint);
    }

    pub(crate) fn known(&self) -> Option<Fingerprint> {
        self.0.get().copied()
    }

    /// Check a previously learned endpoint before a driver starts another session.
    pub(crate) async fn check(&self, host: &str, port: u16) -> Result<(), String> {
        let Some(expected) = self.known() else {
            return Ok(());
        };
        let ip = literal(host).ok_or_else(changed)?;
        verify(ip, port, expected).await
    }
}

pub(crate) fn literal(host: &str) -> Option<Ipv4Addr> {
    host.parse::<Ipv4Addr>()
        .ok()
        .filter(|ip| is_lan_ip((*ip).into()))
}

pub(super) struct Neighbor {
    ip: Ipv4Addr,
    index: u32,
    fingerprint: Fingerprint,
    reachable: bool,
}

impl Neighbor {
    pub(super) fn new(ip: Ipv4Addr, index: u32, mac: [u8; 6], reachable: bool) -> Option<Self> {
        if mac == [0; 6] || mac[0] & 1 != 0 || !is_lan_ip(ip.into()) {
            return None;
        }
        Some(Self {
            ip,
            index,
            fingerprint: Sha256::digest(mac).into(),
            reachable,
        })
    }
}

struct Network {
    interfaces: Vec<NetworkInterface>,
    neighbors: Vec<Neighbor>,
}

impl Network {
    async fn read() -> Result<Self, String> {
        static READS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let permit = READS
            .acquire()
            .await
            .map_err(|_| t!("printers.recovery.unavailable").into_owned())?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            Ok(Self {
                interfaces: native::interfaces()?,
                neighbors: native::neighbors()?,
            })
        })
        .await
        .map_err(|_| t!("printers.recovery.unavailable").into_owned())?
    }

    fn route(&self, ip: Ipv4Addr) -> Option<(u32, IpAddr)> {
        let target = IpAddr::V4(ip);
        if self
            .interfaces
            .iter()
            .any(|nic| nic.addresses.iter().any(|(local, _)| *local == target))
        {
            return None;
        }
        let mut routes = self
            .interfaces
            .iter()
            .filter_map(|nic| nic.source(target).map(|source| (nic.index, source)));
        let route = routes.next()?;
        routes.next().is_none().then_some(route)
    }

    fn current(&self, ip: Ipv4Addr) -> Option<Fingerprint> {
        let (index, _) = self.route(ip)?;
        let mut records = self
            .neighbors
            .iter()
            .filter(|n| n.ip == ip && n.index == index);
        let peer = records.next()?;
        (peer.reachable && records.next().is_none()).then_some(peer.fingerprint)
    }

    fn announcement_interface(
        &self,
        old: Ipv4Addr,
        expected: Fingerprint,
    ) -> Option<&NetworkInterface> {
        if self
            .neighbors
            .iter()
            .any(|n| n.fingerprint == expected && (n.ip != old || n.reachable))
        {
            return None;
        }
        let (index, _) = self.route(old)?;
        self.interfaces.iter().find(|nic| nic.index == index)
    }

    fn candidate(&self, old: Ipv4Addr, expected: Fingerprint) -> Result<Ipv4Addr, String> {
        let mut matches = self
            .neighbors
            .iter()
            .filter(|n| n.fingerprint == expected && (n.ip != old || n.reachable));
        let first = matches
            .next()
            .ok_or_else(|| t!("printers.recovery.missing").into_owned())?;
        if matches.next().is_some() || self.route(first.ip).map(|r| r.0) != Some(first.index) {
            return Err(t!("printers.recovery.ambiguous").into_owned());
        }
        if first.ip == old {
            return Err(t!("printers.recovery.unchanged").into_owned());
        }
        Ok(first.ip)
    }
}

pub(crate) async fn learn<'a>(
    printers: impl Iterator<
        Item = (
            LocalPrinterId,
            &'a str,
            &'a tokio::sync::watch::Receiver<PrinterState>,
        ),
    >,
) -> Result<BTreeMap<LocalPrinterId, Fingerprint>, String> {
    let pending = printers
        .filter_map(|(id, host, receiver)| {
            let ip = literal(host)?;
            let state = receiver.borrow();
            (state.lan_peer.known().is_none() && state.telemetry_ready).then_some((
                id,
                ip,
                receiver,
                state.connection_epoch,
            ))
        })
        .collect::<Vec<_>>();
    if pending.is_empty() {
        return Ok(BTreeMap::new());
    }
    let network = Network::read().await?;
    Ok(pending
        .into_iter()
        .filter_map(|(id, ip, receiver, epoch)| {
            let state = receiver.borrow();
            let key = network.current(ip)?;
            (state.telemetry_ready && state.connection_epoch == epoch).then_some((id, key))
        })
        .collect())
}

fn changed() -> String {
    t!("printers.recovery.changed").into_owned()
}

async fn verify(ip: Ipv4Addr, port: u16, expected: Fingerprint) -> Result<(), String> {
    let network = Network::read().await?;
    let route = network.route(ip).ok_or_else(changed)?;
    if network.current(ip).is_some_and(|found| found != expected) {
        return Err(changed());
    }
    // A TCP handshake refreshes the neighbor entry without submitting credentials.
    let socket = tokio::net::TcpSocket::new_v4().map_err(|_| changed())?;
    socket
        .bind(SocketAddr::new(route.1, 0))
        .map_err(|_| changed())?;
    let _stream = tokio::time::timeout(
        Duration::from_millis(1500),
        socket.connect(SocketAddr::new(ip.into(), port)),
    )
    .await
    .map_err(|_| changed())?
    .map_err(|_| changed())?;
    let fresh = Network::read().await?;
    if fresh.route(ip) != Some(route) || fresh.current(ip) != Some(expected) {
        return Err(changed());
    }
    Ok(())
}

async fn locate(old: Ipv4Addr, port: u16, peer: Fingerprint) -> Result<Ipv4Addr, String> {
    let mut network = Network::read().await?;
    if let Some(nic) = network.announcement_interface(old, peer) {
        // The neighbor cache may be empty after reboot. An announcement alone is never a match.
        let mut view = super::DiscoveryView::default();
        let (sender, _) = tokio::sync::watch::channel(Arc::new(view.clone()));
        super::announcements(nic, &mut view, &sender).await;
        network = Network::read().await?;
    }
    let ip = network.candidate(old, peer)?;
    verify(ip, port, peer).await?;
    Ok(ip)
}

pub(crate) async fn confirm(
    printer: Option<&crate::config::PrinterConfig>,
    draft: &crate::config::PrinterDraft,
) -> bool {
    let Some(printer) = printer else { return false };
    let connection = &printer.connection;
    let (Some(peer), Some(old), Some(new)) = (
        printer.lan_peer,
        literal(&connection.host),
        literal(&draft.host),
    ) else {
        return false;
    };
    draft.protocol == Some(connection.protocol)
        && draft.tls == connection.tls
        && draft.port == connection.port
        && new != old
        && verify(new, draft.port, peer).await.is_ok()
        && Network::read()
            .await
            .and_then(|network| network.candidate(old, peer))
            == Ok(new)
}

impl super::DiscoveryHandle {
    pub(crate) async fn find_peer(
        &self,
        old: Ipv4Addr,
        port: u16,
        peer: Fingerprint,
    ) -> Result<Ipv4Addr, String> {
        let permit = self
            .single
            .clone()
            .try_acquire_owned()
            .map_err(|_| t!("printers.recovery.busy").into_owned())?;
        let (mut send, receive) = tokio::sync::oneshot::channel();
        let mut shutdown = self.shutdown.clone();
        self.runtime.spawn(async move {
            let _permit = permit;
            tokio::select! {
                biased;
                _ = send.closed() => {}
                _ = super::stopped(&mut shutdown) => {}
                result = locate(old, port, peer) => { let _ = send.send(result); }
            }
        });
        receive
            .await
            .map_err(|_| t!("printers.recovery.unavailable").into_owned())?
    }
}

#[cfg(test)]
#[path = "../../test/discovery/recovery/test.rs"]
mod tests;
