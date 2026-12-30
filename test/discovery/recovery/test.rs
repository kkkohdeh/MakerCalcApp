use super::*;
use crate::config::{PersistedConfig, PrinterDraft, Protocol};

const MAC: [u8; 6] = [2, 1, 2, 3, 4, 5];

fn nic(index: u32, address: &str, prefix: u8) -> NetworkInterface {
    NetworkInterface {
        index,
        name: String::new(),
        addresses: vec![(address.parse().unwrap(), prefix)],
    }
}

fn peer(address: &str, index: u32, reachable: bool) -> Neighbor {
    let state = if reachable {
        NeighborState::Reachable
    } else {
        NeighborState::Stale
    };
    Neighbor::new(address.parse().unwrap(), index, MAC, state).unwrap()
}

#[test]
fn shared_ethernet_and_wifi_follow_current_interface_and_prefix() {
    for (local, prefix, old, new) in [
        ("192.168.137.1", 24, "192.168.137.18", "192.168.137.90"),
        ("172.19.44.1", 27, "10.0.0.31", "172.19.44.28"),
        ("169.254.19.5", 16, "169.254.10.3", "169.254.143.6"),
        ("10.42.1.70", 22, "10.42.0.7", "10.42.3.44"),
    ] {
        let network = Network {
            interfaces: vec![nic(1, "192.168.1.2", 24), nic(42, local, prefix)],
            neighbors: vec![peer(old, 42, false), peer(new, 42, true)],
        };
        let new = new.parse().unwrap();
        let fingerprint = network.current(new).unwrap();
        assert_eq!(
            network.candidate(old.parse().unwrap(), fingerprint),
            Ok(new)
        );
    }
}

#[test]
fn permanent_windows_neighbor_can_be_learned_and_found_after_an_ip_change() {
    use windows_sys::Win32::{NetworkManagement::IpHelper::MIB_IPNET_ROW2, Networking::WinSock::*};

    let old = Ipv4Addr::new(192, 168, 137, 14);
    let new = Ipv4Addr::new(192, 168, 137, 27);
    let row = |ip: Ipv4Addr| {
        let mut row = MIB_IPNET_ROW2 {
            Address: SOCKADDR_INET {
                Ipv4: SOCKADDR_IN {
                    sin_family: AF_INET,
                    sin_addr: IN_ADDR {
                        S_un: IN_ADDR_0 {
                            S_addr: u32::from_ne_bytes(ip.octets()),
                        },
                    },
                    ..Default::default()
                },
            },
            InterfaceIndex: 42,
            PhysicalAddressLength: 6,
            State: NlnsPermanent,
            ..Default::default()
        };
        row.PhysicalAddress[..6].copy_from_slice(&MAC);
        row
    };
    let mut network = Network {
        interfaces: vec![nic(1, "192.168.1.2", 24), nic(42, "192.168.137.1", 24)],
        neighbors: vec![native::ipv4_neighbor(&row(old)).unwrap()],
    };
    let fingerprint = network.current(old).unwrap();
    let mut old_row = row(old);
    old_row.State = NlnsUnreachable;
    assert!(native::ipv4_neighbor(&old_row).is_none());
    network.neighbors = vec![native::ipv4_neighbor(&row(new)).unwrap()];
    assert_eq!(network.current(new), Some(fingerprint));
    assert_eq!(network.candidate(old, fingerprint), Ok(new));

    network
        .neighbors
        .push(native::ipv4_neighbor(&row(old)).unwrap());
    assert_eq!(network.candidate(old, fingerprint), Ok(new));
    let source = "192.168.137.1".parse().unwrap();
    assert!(network.permanent_on_route(old, fingerprint, (42, source)));
    assert!(!network.permanent_on_route(old, fingerprint, (7, source)));

    network
        .neighbors
        .push(native::ipv4_neighbor(&row(Ipv4Addr::new(192, 168, 137, 30))).unwrap());
    assert!(network.candidate(old, fingerprint).is_err());
}

#[tokio::test]
async fn keeps_ambiguity_when_the_previous_address_accepts_connections() {
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    assert_eq!(
        check_previous_address(Ipv4Addr::LOCALHOST, port, Ipv4Addr::LOCALHOST.into()).await,
        Err(ambiguous())
    );
}

#[test]
fn refuses_ambiguous_routes_stale_learning_and_wrong_interfaces() {
    let ip = "192.168.1.33".parse().unwrap();
    let old = "192.168.1.10".parse().unwrap();
    let mut network = Network {
        interfaces: vec![nic(1, "192.168.1.2", 24)],
        neighbors: vec![peer("192.168.1.33", 1, false)],
    };
    let fingerprint = network.neighbors[0].fingerprint;
    assert_eq!(network.current(ip), None);
    network.neighbors[0].state = NeighborState::Reachable;
    assert!(network.candidate(ip, fingerprint).is_err());
    assert!(network.candidate(old, [4; 32]).is_err());
    network.neighbors.push(peer("192.168.1.10", 1, true));
    assert!(network.candidate(old, fingerprint).is_err());
    network.neighbors.pop();
    network.interfaces.push(nic(2, "192.168.1.3", 24));
    assert!(network.candidate(old, fingerprint).is_err());
    network.interfaces.remove(0);
    assert_eq!(network.current(ip), None);
    assert!(network.candidate(old, fingerprint).is_err());
}

#[test]
fn ignores_invalid_endpoints_and_non_unicast_peers() {
    for host in [
        "localhost",
        "printer.local",
        "::1",
        "127.0.0.1",
        "203.0.113.9",
    ] {
        assert_eq!(literal(host), None);
    }
    let ip = "10.1.1.4".parse().unwrap();
    for mac in [[0; 6], [255; 6], [1, 0, 0, 0, 0, 1]] {
        assert!(Neighbor::new(ip, 1, mac, NeighborState::Reachable).is_none());
    }
    let network = Network {
        interfaces: vec![nic(7, "10.1.1.1", 24)],
        neighbors: vec![],
    };
    for host in ["10.1.1.1", "10.1.1.0", "10.1.1.255", "10.1.2.8"] {
        assert!(network.route(host.parse().unwrap()).is_none());
    }
}

#[test]
fn learned_identity_is_shared_by_one_session_only() {
    let identity = LanPeer::default();
    let receiver = identity.clone();
    identity.remember([7; 32]);
    identity.remember([9; 32]);
    assert_eq!(receiver.known(), Some([7; 32]));
    assert_eq!(LanPeer::default().known(), None);
    assert_eq!(format!("{identity:?}"), "LanPeer");
}

#[test]
fn cold_cache_uses_the_saved_lan_without_assuming_a_gateway_or_a_specific_subnet() {
    let old = "172.22.51.80".parse().unwrap();
    let mut network = Network {
        interfaces: vec![nic(11, "192.168.1.220", 24), nic(72, "172.22.51.65", 26)],
        neighbors: vec![],
    };
    assert_eq!(
        network.announcement_interface(old, [7; 32]).unwrap().index,
        72
    );
    network.interfaces.push(nic(90, "172.22.51.68", 26));
    assert!(network.announcement_interface(old, [7; 32]).is_none());
}

#[test]
fn reassigned_old_ip_never_identifies_a_different_device_as_the_saved_printer() {
    let old = "192.168.137.3".parse().unwrap();
    let new = "192.168.137.50".parse().unwrap();
    let expected = peer("192.168.137.3", 1, true).fingerprint;
    let mut network = Network {
        interfaces: vec![nic(1, "192.168.137.1", 24)],
        neighbors: vec![Neighbor::new(old, 1, [4; 6], NeighborState::Reachable).unwrap()],
    };
    assert_ne!(network.current(old), Some(expected));
    assert!(network.candidate(old, expected).is_err());
    network.neighbors.push(peer("192.168.137.50", 1, true));
    assert_eq!(network.candidate(old, expected), Ok(new));
}

#[test]
fn all_protocols_preserve_their_own_settings_and_protected_credentials() {
    use crate::config::MoonrakerAuth;
    for (protocol, port) in [
        (Protocol::Moonraker, 7130),
        (Protocol::Flashforge, 8898),
        (Protocol::Prusalink, 80),
        (Protocol::Bambulab, 8883),
    ] {
        let mut config = PersistedConfig::empty();
        let id = config.add_printer(draft("192.168.137.2")).unwrap();
        let p = &mut config.printers[0];
        p.lan_peer = Some([8; 32]);
        p.connection.protocol = protocol;
        p.connection.port = port;
        p.connection.tls = protocol == Protocol::Moonraker;
        p.connection.auth = MoonrakerAuth::ApiKey {
            secret_dpapi: vec![1, 2, 3],
        };
        let mut changed = draft("192.168.137.77");
        changed.protocol = Some(protocol);
        changed.port = port;
        changed.tls = p.connection.tls;
        changed.trusted_lan = false;
        assert!(config.update_printer(id, changed.clone(), false).is_err());
        config.update_printer(id, changed, true).unwrap();
        let p = &config.printers[0];
        assert_eq!(p.local_id, id);
        assert_eq!(p.lan_peer, Some([8; 32]));
        assert_eq!(p.connection.protocol, protocol);
        assert_eq!(p.connection.port, port);
        assert_eq!(p.connection.tls, protocol == Protocol::Moonraker);
        assert!(
            matches!(&p.connection.auth, MoonrakerAuth::ApiKey {secret_dpapi} if secret_dpapi == &[1,2,3])
        );
    }
}

#[tokio::test]
async fn no_learning_before_valid_telemetry_or_for_dns_names() {
    let id = LocalPrinterId(9);
    let (sender, receiver) = tokio::sync::watch::channel(PrinterState::new(id));
    assert!(
        learn(std::iter::once((id, "192.168.137.14", &receiver)))
            .await
            .unwrap()
            .is_empty()
    );
    sender.send_modify(|state| state.telemetry_ready = true);
    assert!(
        learn(std::iter::once((id, "printer.local", &receiver)))
            .await
            .unwrap()
            .is_empty()
    );
}

#[test]
fn recovery_messages_have_matching_english_and_spanish_parameters() {
    let en: serde_json::Value =
        serde_json::from_str(include_str!("../../../locales/printers/en.json")).unwrap();
    let es: serde_json::Value =
        serde_json::from_str(include_str!("../../../locales/printers/es.json")).unwrap();
    let en = en["printers"]["recovery"].as_object().unwrap();
    let es = es["printers"]["recovery"].as_object().unwrap();
    assert!(!en.is_empty());
    assert_eq!(en.len(), es.len());
    fn params(s: &str) -> std::collections::BTreeSet<&str> {
        s.split("%{")
            .skip(1)
            .map(|p| p.split_once('}').unwrap().0)
            .collect()
    }
    for (key, value) in en {
        let english = value.as_str().unwrap();
        let spanish = es[key].as_str().unwrap();
        assert!(!english.is_empty() && !spanish.is_empty());
        assert_eq!(params(english), params(spanish));
    }
}

fn draft(host: &str) -> PrinterDraft {
    PrinterDraft {
        name: "Taller".into(),
        remote_physical: false,
        host: host.into(),
        port: 7125,
        tls: false,
        api_key: None,
        trusted_lan: true,
        protocol: Some(Protocol::Moonraker),
        light_bindings: Default::default(),
    }
}

#[test]
fn recovery_preserves_local_id_and_persisted_peer_and_rejects_duplicates() {
    let mut config = PersistedConfig::empty();
    let id = config.add_printer(draft("192.168.137.12")).unwrap();
    let json = serde_json::to_string(&config).unwrap();
    assert!(!json.contains("lan_peer"));
    let mut config: PersistedConfig = serde_json::from_str(&json).unwrap();
    config.printers[0].lan_peer = Some([7; 32]);
    config
        .update_printer(id, draft("192.168.137.20"), true)
        .unwrap();
    let mut loaded: PersistedConfig =
        serde_json::from_slice(&serde_json::to_vec(&config).unwrap()).unwrap();
    assert_eq!(loaded.printers.len(), 1);
    assert_eq!(loaded.printers[0].local_id, id);
    assert_eq!(loaded.printers[0].lan_peer, Some([7; 32]));
    loaded.add_printer(draft("192.168.137.21")).unwrap();
    assert!(
        loaded
            .update_printer(id, draft("192.168.137.21"), true)
            .is_err()
    );
    assert_eq!(loaded.printers[0].connection.host, "192.168.137.20");
    loaded
        .update_printer(id, draft("192.168.137.30"), false)
        .unwrap();
    assert_eq!(loaded.printers[0].lan_peer, None);
}
