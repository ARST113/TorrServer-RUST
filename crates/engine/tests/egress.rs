//! Egress control (the `proxy` feature) as a kill switch: peers are dialed
//! only through the configured proxy or interface, never around it.
#![cfg(feature = "proxy")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::Duration;

use seedpipe_engine::{AddOptions, Engine, EngineConfig};
use seedpipe_wire::{Egress, Socks5Proxy};
use support::Fixture;
use tokio::{net::TcpListener, time::timeout};

fn config(egress: Egress) -> EngineConfig {
    EngineConfig {
        hash_threads: Some(1),
        dht: false,
        egress: Some(egress),
        ..EngineConfig::default()
    }
}

#[tokio::test]
async fn a_proxy_that_is_down_lets_no_peer_traffic_out() {
    let peer = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let down = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("socks5://user:secret@{}", down.local_addr().unwrap());
    drop(down);
    let proxy = Egress::Socks5(Socks5Proxy::parse(&url).unwrap());
    let engine = Engine::start(EngineConfig {
        dht: true,
        public_trackers: false,
        ..config(proxy)
    })
    .await;
    assert_eq!(engine.peer_port(), 0, "no inbound peers behind a proxy");
    assert!(engine.config().listen.is_none());
    let egress = engine.egress().unwrap();
    assert!(egress.starts_with("SOCKS5 proxy 127.0.0.1:"), "{egress}");
    assert!(!egress.contains("secret"));

    let fx = Fixture::new(16 * 1024, &[64 * 1024], 3);
    let _torrent = engine
        .add(
            fx.meta(),
            AddOptions {
                peers: vec![peer.local_addr().unwrap()],
                ..AddOptions::default()
            },
        )
        .unwrap();
    let reached = timeout(Duration::from_secs(2), peer.accept()).await;
    assert!(reached.is_err(), "the peer was dialed around the proxy");
    assert_eq!(engine.dht_nodes(), None, "no DHT behind a proxy");
    engine.shutdown().await;
}

#[tokio::test]
async fn a_missing_interface_means_no_listener_and_no_dials() {
    let peer = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let engine = Engine::start(config(Egress::Interface("seedpipe-none0".into()))).await;
    assert_eq!(engine.peer_port(), 0);
    assert!(
        engine
            .listen_error()
            .is_some_and(|e| e.contains("seedpipe-none0"))
    );
    let fx = Fixture::new(16 * 1024, &[64 * 1024], 4);
    let _torrent = engine
        .add(
            fx.meta(),
            AddOptions {
                peers: vec![peer.local_addr().unwrap()],
                ..AddOptions::default()
            },
        )
        .unwrap();
    let reached = timeout(Duration::from_secs(2), peer.accept()).await;
    assert!(
        reached.is_err(),
        "the peer was dialed outside the interface"
    );
    engine.shutdown().await;
}

#[tokio::test]
async fn a_bound_address_listens_and_dials_from_it() {
    let peer = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let engine = Engine::start(config(Egress::Address([127, 0, 0, 1].into()))).await;
    assert_eq!(
        engine.config().listen.map(|a| a.ip()),
        Some([127, 0, 0, 1].into())
    );
    assert_ne!(engine.peer_port(), 0);
    let fx = Fixture::new(16 * 1024, &[64 * 1024], 5);
    let _torrent = engine
        .add(
            fx.meta(),
            AddOptions {
                peers: vec![peer.local_addr().unwrap()],
                ..AddOptions::default()
            },
        )
        .unwrap();
    let (_, from) = timeout(Duration::from_secs(5), peer.accept())
        .await
        .expect("dialed")
        .unwrap();
    assert_eq!(from.ip(), std::net::IpAddr::from([127, 0, 0, 1]));
    engine.shutdown().await;
}
