//! Review 4: connector bookkeeping vs inbound notices for the same address.
// SO_REUSEPORT (TcpSocket::set_reuseport) exists only on Unix.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use seedpipe_engine::{AddOptions, Engine, EngineConfig};
use seedpipe_wire::{Capabilities, Handshake, Id20, PeerConnection, Role};
use support::Fixture;
use tokio::net::TcpSocket;

const CAPS: Capabilities = Capabilities {
    extended: true,
    fast: true,
    dht: false,
};

/// A uTP peer (libtorrent-style) dials out from its listen address, so an inbound
/// connection can carry exactly the address of a book entry that is live outbound.
/// When that inbound connection closes, the actor's `tell_closed(X)` makes the
/// connector drop X from `live` and penalise it, although the outbound connection
/// to X is still up: after the 1 s backoff X is dialed a second time while still
/// connected. Simulated here with TCP and SO_REUSEPORT.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn review4_inbound_same_addr_redials_live_peer() {
    let fx = Fixture::new(64 * 1024, &[1024 * 1024], 41);
    let ih = fx.info_hash;
    let sock = TcpSocket::new_v4().unwrap();
    sock.set_reuseaddr(true).unwrap();
    sock.set_reuseport(true).unwrap();
    sock.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let addr: SocketAddr = sock.local_addr().unwrap();
    let listener = sock.listen(16).unwrap();
    let log: Arc<Mutex<Vec<Instant>>> = Arc::new(Mutex::new(Vec::new()));
    let log2 = log.clone();
    tokio::spawn(async move {
        loop {
            let Ok((s, _)) = listener.accept().await else {
                return;
            };
            log2.lock().unwrap().push(Instant::now());
            let local = Handshake::new(ih, Id20::new([9u8; 20]), CAPS);
            tokio::spawn(async move {
                let Ok(mut peer) = PeerConnection::open(s, &local, Role::Inbound).await else {
                    return;
                };
                // Hold until the engine hangs up.
                while peer.receive().await.is_ok() {}
            });
        }
    });

    let eng = Engine::start(EngineConfig {
        cache_bytes: 16 << 20,
        hash_threads: Some(1),
        dht: false,
        peer_target: 8,
        // One connection per dial: no encrypted try before the plaintext one.
        encryption: seedpipe_engine::Encryption::Off,
        listen: Some("127.0.0.1:0".parse().unwrap()),
        ..EngineConfig::default()
    })
    .await;
    let port = eng.peer_port();
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers: vec![addr],
                ..AddOptions::default()
            },
        )
        .unwrap();
    // Wait for the outbound connection.
    for _ in 0..50 {
        if !log.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(log.lock().unwrap().len(), 1, "outbound dial did not happen");
    tokio::time::sleep(Duration::from_millis(300)).await;

    // Inbound from the same address, then hang up.
    let out = TcpSocket::new_v4().unwrap();
    out.set_reuseaddr(true).unwrap();
    out.set_reuseport(true).unwrap();
    out.bind(addr).unwrap();
    let s = out
        .connect(SocketAddr::from(([127, 0, 0, 1], port)))
        .await
        .expect("inbound connect from the book address");
    let local = Handshake::new(ih, Id20::new([7u8; 20]), CAPS);
    let conn = PeerConnection::open(s, &local, Role::Outbound)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let peak = t
        .counters()
        .peers
        .load(std::sync::atomic::Ordering::Relaxed);
    drop(conn);

    tokio::time::sleep(Duration::from_secs(4)).await;
    let n = log.lock().unwrap().len();
    eng.shutdown().await;
    assert_eq!(peak, 2, "inbound was not taken in (setup)");
    assert_eq!(
        n, 1,
        "a live outbound peer was redialed ({n} dials) after an inbound connection \
         from the same address closed"
    );
}
