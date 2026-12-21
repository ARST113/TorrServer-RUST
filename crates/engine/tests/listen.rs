//! The peer listener: dual-stack by default, a free port when the configured
//! one is taken, and the automatic port kept across restarts.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
};

use seedpipe_engine::{Engine, EngineConfig, MemStore, MetaStore};
use tokio::net::TcpStream;

fn config(listen: SocketAddr) -> EngineConfig {
    EngineConfig {
        hash_threads: Some(1),
        dht: false,
        upnp: false,
        listen: Some(listen),
        ..EngineConfig::default()
    }
}

/// Whether this host has an IPv6 loopback to test with.
fn has_ipv6() -> bool {
    std::net::TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).is_ok()
}

#[tokio::test]
async fn the_default_listener_accepts_ipv6_and_ipv4_peers() {
    let defaults = EngineConfig::default();
    let engine = Engine::start(EngineConfig {
        hash_threads: Some(1),
        dht: false,
        upnp: false,
        ..defaults
    })
    .await;
    let port = engine.peer_port();
    assert_ne!(port, 0);
    assert!(engine.listen_error().is_none());
    TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .expect("IPv4 peer");
    if has_ipv6() {
        TcpStream::connect((Ipv6Addr::LOCALHOST, port))
            .await
            .expect("IPv6 peer");
    }
    engine.shutdown().await;
}

#[tokio::test]
async fn a_taken_fixed_port_falls_back_to_a_free_one_and_says_why() {
    let held = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let taken = held.local_addr().unwrap();
    let engine = Engine::start(config(taken)).await;
    let port = engine.peer_port();
    assert_ne!(port, 0, "listening on another port");
    assert_ne!(port, taken.port());
    assert!(engine.listen_error().is_some());
    TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .expect("peers reach the fallback port");
    engine.shutdown().await;
}

#[tokio::test]
async fn an_address_that_never_binds_leaves_the_engine_outbound_only() {
    // TEST-NET-1 is never assigned to this host.
    let engine = Engine::start(config(SocketAddr::from(([192, 0, 2, 1], 6881)))).await;
    assert_eq!(engine.peer_port(), 0);
    assert!(engine.listen_error().is_some());
    engine.shutdown().await;
}

#[tokio::test]
async fn the_automatic_port_is_kept_across_restarts() {
    let store: Arc<dyn MetaStore> = Arc::new(MemStore::default());
    let auto = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
    let first = Engine::start_with_store(config(auto), store.clone()).await;
    let port = first.peer_port();
    assert_ne!(port, 0);
    assert!(first.listen_error().is_none());
    first.shutdown().await;
    let saved = store.get_value("bt_port_auto_v1").unwrap();
    assert_eq!(saved, Some(port.to_string().into_bytes()));

    let second = Engine::start_with_store(config(auto), store.clone()).await;
    assert_eq!(second.peer_port(), port, "the same port after a restart");
    second.shutdown().await;
}

#[tokio::test]
async fn a_saved_port_now_taken_picks_and_saves_another_without_an_error() {
    let store: Arc<dyn MetaStore> = Arc::new(MemStore::default());
    let held = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let taken = held.local_addr().unwrap().port();
    store
        .put_value("bt_port_auto_v1", taken.to_string().as_bytes())
        .unwrap();
    let engine = Engine::start_with_store(
        config(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))),
        store.clone(),
    )
    .await;
    let port = engine.peer_port();
    assert!(port != 0 && port != taken);
    assert!(
        engine.listen_error().is_none(),
        "an automatic port never fails"
    );
    engine.shutdown().await;
    assert_eq!(
        store.get_value("bt_port_auto_v1").unwrap(),
        Some(port.to_string().into_bytes())
    );
}

#[tokio::test]
async fn a_fixed_port_is_never_replaced_by_the_saved_one() {
    let store: Arc<dyn MetaStore> = Arc::new(MemStore::default());
    store.put_value("bt_port_auto_v1", b"1").unwrap();
    let mut tries = 0;
    let (engine, fixed) = loop {
        let probe = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let fixed = probe.local_addr().unwrap();
        drop(probe);
        let engine = Engine::start_with_store(config(fixed), store.clone()).await;
        // Anything else on this host may take the port before the engine does,
        // and then the engine says so.
        tries += 1;
        if engine.listen_error().is_none() || tries == 5 {
            break (engine, fixed);
        }
        engine.shutdown().await;
    };
    assert_eq!(engine.peer_port(), fixed.port());
    engine.shutdown().await;
    assert_eq!(
        store.get_value("bt_port_auto_v1").unwrap(),
        Some(b"1".to_vec())
    );
}
