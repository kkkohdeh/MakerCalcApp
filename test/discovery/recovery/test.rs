use super::*;

const MAC: [u8; 6] = [2, 1, 2, 3, 4, 5];

fn nic(index: u32, address: &str, prefix: u8) -> NetworkInterface {
    NetworkInterface {
        index,
        name: String::new(),
        addresses: vec![(address.parse().unwrap(), prefix)],
    }
}

fn peer(address: &str, index: u32, reachable: bool) -> Neighbor {
    Neighbor::new(address.parse().unwrap(), index, MAC, reachable).unwrap()
}

#[test]
fn refuses_ambiguous_routes_stale_learning_and_wrong_interfaces() {
    let ip = "192.168.1.33".parse().unwrap();
    let mut network = Network {
        interfaces: vec![nic(1, "192.168.1.2", 24)],
        neighbors: vec![peer("192.168.1.33", 1, false)],
    };
    assert_eq!(network.current(ip), None);
    network.neighbors[0].reachable = true;
    network.interfaces.push(nic(2, "192.168.1.3", 24));
    network.interfaces.remove(0);
    assert_eq!(network.current(ip), None);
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
        assert!(Neighbor::new(ip, 1, mac, true).is_none());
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
