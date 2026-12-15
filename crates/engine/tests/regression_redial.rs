//! Review 3: PeerBook redial (connector) behaviour.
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

use seedpipe_engine::{AddOptions, Engine, EngineConfig};
use seedpipe_wire::{Capabilities, Handshake, Id20, PeerConnection, Role};
use support::Fixture;
use tokio::net::TcpListener;

const CAPS: Capabilities = Capabilities {
    extended: true,
    fast: true,
    dht: false,
};

async fn engine(peer_target: usize) -> Engine {
    Engine::start(EngineConfig {
        cache_bytes: 16 << 20,
        hash_threads: Some(1),
        dht: false,
        peer_target,
        listen: None,
        ..EngineConfig::default()
    })
    .await
}

/// A peer that completes the handshake and then, if `hold` is false, hangs up at
/// once; if `hold` is true it keeps the connection until `kill` is set. Returns its
/// address and the times of each accepted connection.
async fn fake_peer(
    ih: Id20,
    hold: bool,
    kill: Arc<AtomicBool>,
) -> (SocketAddr, Arc<Mutex<Vec<Instant>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let log2 = log.clone();
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = listener.accept().await else {
                return;
            };
            if kill.load(Ordering::Acquire) {
                drop(sock);
                continue;
            }
            log2.lock().unwrap().push(Instant::now());
            let local = Handshake::new(ih, Id20::new([9u8; 20]), CAPS);
            let kill = kill.clone();
            tokio::spawn(async move {
                let Ok(mut peer) = PeerConnection::open(sock, &local, Role::Inbound).await else {
                    return;
                };
                if !hold {
                    return;
                }
                while !kill.load(Ordering::Acquire) {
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

/// A peer that handshakes and hangs up at once gets `record_success` on every
/// handshake, which resets its failure count, so `record_failure` on the following
/// PeerGone always backs off just 1 s: it is redialed every ~1-2 s forever instead
/// of backing off 1, 2, 4, 8 ... 60 s.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn review3_flapping_peer_backoff_grows() {
    let fx = Fixture::new(64 * 1024, &[1024 * 1024], 31);
    let (addr, log) = fake_peer(fx.info_hash, false, Arc::new(AtomicBool::new(false))).await;
    let eng = engine(8).await;
    let _t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers: vec![addr],
                ..AddOptions::default()
            },
        )
        .unwrap();
    tokio::time::sleep(Duration::from_secs(16)).await;
    let n = log.lock().unwrap().len();
    eng.shutdown().await;
    // Doubling backoff (1+2+4+8 = 15 s) allows about 5 connections in 16 s.
    assert!(
        n <= 6,
        "a peer that drops right after the handshake was dialed {n} times in 16 s"
    );
}

/// The fill computes room as `target - (peers + dialing)`, but a dial that has
/// finished (removed from `dialing`) and whose `NewPeer` the actor has not handled
/// yet is in neither count: the connector dials again past the target, and the
/// actor refuses the extra peer after a full handshake.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn review3_no_dials_past_target() {
    let eng = engine(1).await;
    let mut overdialed = 0;
    let mut torrents = Vec::new();
    for i in 0..8u64 {
        let fx = Fixture::new(64 * 1024, &[1024 * 1024], 100 + i);
        let never = Arc::new(AtomicBool::new(false));
        let (a, la) = fake_peer(fx.info_hash, true, never.clone()).await;
        let (b, lb) = fake_peer(fx.info_hash, true, never).await;
        let t = eng
            .add(
                fx.meta(),
                AddOptions {
                    peers: vec![a, b],
                    ..AddOptions::default()
                },
            )
            .unwrap();
        torrents.push((t, la, lb));
    }
    tokio::time::sleep(Duration::from_secs(3)).await;
    for (_, la, lb) in &torrents {
        if !la.lock().unwrap().is_empty() && !lb.lock().unwrap().is_empty() {
            overdialed += 1;
        }
    }
    eng.shutdown().await;
    assert_eq!(
        overdialed, 0,
        "{overdialed} of 8 torrents with peer_target 1 handshook with both peers"
    );
}

#[tokio::test]
async fn dial_concurrency_above_peer_target_is_safe() {
    let fx = Fixture::new(64 * 1024, &[1024 * 1024], 31);
    let kill = Arc::new(AtomicBool::new(false));
    let (addr, log) = fake_peer(fx.info_hash, true, kill.clone()).await;
    let eng = Engine::start(EngineConfig {
        cache_bytes: 16 << 20,
        hash_threads: Some(1),
        dht: false,
        peer_target: 1,
        dial_concurrency: usize::MAX,
        // One connection per dial: no encrypted try before the plaintext one.
        encryption: seedpipe_engine::Encryption::Off,
        listen: None,
        ..EngineConfig::default()
    })
    .await;
    let torrent = eng
        .add(
            fx.meta(),
            AddOptions {
                peers: vec![addr],
                ..AddOptions::default()
            },
        )
        .unwrap();

    tokio::time::timeout(Duration::from_secs(2), async {
        while torrent.counters().peers.load(Ordering::Relaxed) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(log.lock().unwrap().len(), 1);
    kill.store(true, Ordering::Release);
    eng.shutdown().await;
}

/// Dials nobody answers do not keep a torrent without peers from trying other
/// addresses, within a bound.
#[tokio::test]
async fn late_dials_make_room_for_others() {
    let fx = Fixture::new(64 * 1024, &[1024 * 1024], 31);
    let mut silent = Vec::new();
    for _ in 0..8 {
        silent.push(TcpListener::bind("127.0.0.1:0").await.unwrap());
    }
    let eng = Engine::start(EngineConfig {
        cache_bytes: 16 << 20,
        hash_threads: Some(1),
        dht: false,
        dial_concurrency: 2,
        // One connection per dial, which waits 8 s for the handshake.
        encryption: seedpipe_engine::Encryption::Off,
        listen: None,
        ..EngineConfig::default()
    })
    .await;
    let opts = AddOptions {
        peers: silent.iter().map(|l| l.local_addr().unwrap()).collect(),
        ..AddOptions::default()
    };
    let _t = eng.add(fx.meta(), opts).unwrap();
    let accept = silent.iter().map(|l| async {
        // Held for a while: a hang-up would end the dial and free its slot.
        let accepted = tokio::time::timeout(Duration::from_secs(3), l.accept()).await;
        if accepted.is_ok() {
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
        accepted.is_ok()
    });
    let dialled = futures::future::join_all(accept).await;
    eng.shutdown().await;
    assert_eq!(dialled.iter().filter(|&&d| d).count(), 4);
}
