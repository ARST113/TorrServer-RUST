//! Peers that held a connection are remembered in the store and dialled first after
//! a restart, before (here: without) any discovery source.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::{
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use seedpipe_engine::{AddOptions, Engine, EngineConfig, MemStore, MetaStore};
use seedpipe_wire::{Capabilities, Handshake, Id20, PeerConnection, Role};
use support::Fixture;
use tokio::net::TcpListener;

const CAPS: Capabilities = Capabilities {
    extended: true,
    fast: true,
    dht: false,
};

fn config() -> EngineConfig {
    EngineConfig {
        cache_bytes: 16 << 20,
        hash_threads: Some(1),
        dht: false,
        peer_target: 4,
        listen: None,
        // Nothing streams here: stay awake (connected) for the whole test.
        sleep_after: Duration::from_secs(60),
        // A route change on this machine (an IPv6 privacy address rotating, a
        // CI runner's network settling) drops every peer, and the redial starts
        // the 10 s that make a peer known over again.
        watch_network: false,
        ..EngineConfig::default()
    }
}

/// A peer that handshakes and holds every connection; logs when each was accepted.
async fn holding_peer(ih: Id20, stop: Arc<AtomicBool>) -> (SocketAddr, Arc<Mutex<Vec<Instant>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let accepted = log.clone();
    tokio::spawn(async move {
        while let Ok((sock, _)) = listener.accept().await {
            accepted.lock().unwrap().push(Instant::now());
            let local = Handshake::new(ih, Id20::new([7u8; 20]), CAPS);
            let stop = stop.clone();
            tokio::spawn(async move {
                let Ok(mut peer) = PeerConnection::open(sock, &local, Role::Inbound).await else {
                    return;
                };
                while !stop.load(Ordering::Acquire) {
                    if tokio::time::timeout(Duration::from_millis(50), peer.receive())
                        .await
                        .is_ok_and(|r| r.is_err())
                    {
                        return;
                    }
                }
            });
        }
    });
    (addr, log)
}

/// Waits up to `limit` for `torrent` to have a connected peer.
async fn wait_for_a_peer(
    torrent: &seedpipe_engine::TorrentHandle,
    limit: Duration,
) -> Result<(), tokio::time::error::Elapsed> {
    tokio::time::timeout(limit, async {
        while torrent.counters().peers.load(Ordering::Relaxed) == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
}

/// Waits until the connection the engine reported has been held for `held`;
/// panics if it dropped or the peer was dialled again meanwhile. (The first dial
/// may be two accepts, an encrypted attempt then plaintext, both before the
/// peer counts as connected.)
async fn hold_the_connection(
    torrent: &seedpipe_engine::TorrentHandle,
    log: &Mutex<Vec<Instant>>,
    held: Duration,
) {
    let since = Instant::now();
    let accepted = log.lock().unwrap().len();
    while since.elapsed() < held {
        assert_eq!(
            log.lock().unwrap().len(),
            accepted,
            "the connection was redialled after {:?}",
            since.elapsed()
        );
        assert_ne!(
            torrent.counters().peers.load(Ordering::Relaxed),
            0,
            "the connection dropped after {:?}",
            since.elapsed()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_peer_that_held_a_connection_is_redialled_after_restart() {
    let fx = Fixture::new(64 * 1024, &[1024 * 1024], 41);
    let stop = Arc::new(AtomicBool::new(false));
    let (addr, log) = holding_peer(fx.info_hash, stop.clone()).await;
    let store = Arc::new(MemStore::default());

    let first = Engine::start_with_store(config(), store.clone()).await;
    let torrent = first
        .add(
            fx.meta(),
            AddOptions {
                peers: vec![addr],
                ..AddOptions::default()
            },
        )
        .unwrap();
    // The 10 s that make a peer known count from the connection, not from `add`:
    // on a slow runner the dial alone can eat a fixed sleep's margin.
    wait_for_a_peer(&torrent, Duration::from_secs(10))
        .await
        .expect("the given peer is dialled");
    // Held long enough to count as known (10 s, with room for the connector to
    // take in the dial it reported), then a clean stop saves it.
    hold_the_connection(&torrent, &log, Duration::from_secs(11)).await;
    first.shutdown().await;
    let key = format!("peers/{}", fx.info_hash.as_string());
    let saved = store
        .get_value(&key)
        .unwrap()
        .expect("known peers are saved on stop");
    assert!(!saved.is_empty());
    let before = log.lock().unwrap().len();

    // Same torrent, no peers given and no DHT: only the saved peer can be dialled.
    let second = Engine::start_with_store(config(), store.clone()).await;
    let torrent = second.add(fx.meta(), AddOptions::default()).unwrap();
    wait_for_a_peer(&torrent, Duration::from_secs(3))
        .await
        .expect("the saved peer is dialled at start");
    assert!(log.lock().unwrap().len() > before);

    // Removing the torrent forgets its peers.
    second.remove(&fx.info_hash).await.unwrap();
    let left = store.get_value(&key).unwrap();
    assert!(left.as_ref().is_none_or(|v| v.is_empty()), "left {left:?}");
    stop.store(true, Ordering::Release);
    second.shutdown().await;
}

/// A temporary torrent saves no known peers, not even on a clean stop: it
/// leaves nothing in the store.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_temporary_torrent_saves_no_known_peers() {
    let fx = Fixture::new(64 * 1024, &[1024 * 1024], 43);
    let stop = Arc::new(AtomicBool::new(false));
    let (addr, _log) = holding_peer(fx.info_hash, stop.clone()).await;
    let store = Arc::new(MemStore::default());
    let engine = Engine::start_with_store(config(), store.clone()).await;
    let torrent = engine
        .add(
            fx.meta(),
            AddOptions {
                peers: vec![addr],
                temporary: true,
                ..AddOptions::default()
            },
        )
        .unwrap();
    wait_for_a_peer(&torrent, Duration::from_secs(10))
        .await
        .expect("the given peer is dialled");
    tokio::time::sleep(Duration::from_secs(12)).await;
    engine.shutdown().await;
    stop.store(true, Ordering::SeqCst);
    let key = format!("peers/{}", fx.info_hash.as_string());
    assert_eq!(store.get_value(&key).unwrap(), None);
}
