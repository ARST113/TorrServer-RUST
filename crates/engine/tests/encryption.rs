//! Protocol encryption (MSE/PE) against loopback peers, both ways.
#![cfg(feature = "mse")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::{net::SocketAddr, sync::atomic::Ordering, time::Duration};

use futures::StreamExt;
use seedpipe_engine::{AddOptions, Encryption, Engine, EngineConfig, FileReader, Link};
use seedpipe_types::FileIdx;
use seedpipe_wire::{BoxConn, Capabilities, Handshake, Id20, PeerConnection, Role, mse};
use support::{Faults, Fixture, seeder};
use tokio::net::TcpStream;

async fn engine(encryption: Encryption) -> Engine {
    Engine::start(EngineConfig {
        cache_bytes: 64 << 20,
        hash_threads: Some(1),
        dht: false,
        upnp: false,
        listen: Some(SocketAddr::from(([127, 0, 0, 1], 0))),
        metadata_timeout: Duration::from_secs(5),
        encryption,
        ..EngineConfig::default()
    })
    .await
}

async fn read_all(mut r: FileReader) -> usize {
    let mut len = 0;
    while let Some(frame) = tokio::time::timeout(Duration::from_secs(20), r.next())
        .await
        .expect("stream stalled")
    {
        len += frame.expect("stream error").len();
    }
    len
}

fn encrypted(eng: &Engine) -> [u64; 2] {
    let e = &eng.metrics().encrypted_peers;
    [e.get(0), e.get(1)]
}

/// Wait for the first encrypted inbound peer to be counted: the engine counts it
/// only after sending its handshake, so a client can be done before that.
async fn inbound_encrypted(eng: &Engine) -> u64 {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while encrypted(eng)[1] == 0 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    encrypted(eng)[1]
}

const FIXTURE: (u32, u64) = (64 * 1024, 512 * 1024);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn require_streams_from_an_encrypted_seeder_and_resolves_magnets() {
    let fx = Fixture::new(FIXTURE.0, &[FIXTURE.1], 11);
    let faults = Faults {
        encrypted: true,
        ..Faults::default()
    };
    let peer = seeder(&fx, faults).await;
    let eng = engine(Encryption::Require).await;
    let opts = AddOptions {
        peers: vec![peer],
        ..AddOptions::default()
    };
    // Magnet metadata over an encrypted connection.
    let magnet = Link::Magnet {
        info_hash: fx.info_hash,
        trackers: Vec::new(),
    };
    let meta = eng.resolve_meta(&magnet, &opts).await.unwrap();
    assert_eq!(meta.info_hash, fx.info_hash);
    let t = eng.add(fx.meta(), opts).unwrap();
    assert_eq!(
        read_all(t.open(FileIdx(0), 0).unwrap()).await,
        FIXTURE.1 as usize
    );
    // The seeder takes only MSE, so both the metadata fetch and the stream
    // were encrypted; the connector counts its own dials.
    assert!(encrypted(&eng)[0] >= 1, "{:?}", encrypted(&eng));
    eng.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn prefer_falls_back_to_plaintext_and_require_does_not() {
    let fx = Fixture::new(FIXTURE.0, &[FIXTURE.1], 12);
    let plain = seeder(&fx, Faults::default()).await;
    let opts = AddOptions {
        peers: vec![plain],
        ..AddOptions::default()
    };

    let eng = engine(Encryption::Prefer).await;
    let t = eng.add(fx.meta(), opts.clone()).unwrap();
    assert_eq!(
        read_all(t.open(FileIdx(0), 0).unwrap()).await,
        FIXTURE.1 as usize
    );
    assert_eq!(encrypted(&eng), [0, 0]);
    eng.shutdown().await;

    let eng = engine(Encryption::Require).await;
    let t = eng.add(fx.meta(), opts).unwrap();
    let _reader = t.open(FileIdx(0), 0).unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(t.counters().peers.load(Ordering::Relaxed), 0);
    let failed = eng.metrics().peer_dials.iter().map(|(_, n)| n).sum::<u64>();
    assert!(failed >= 1, "the plaintext seeder was dialled and refused");
    eng.shutdown().await;
}

fn hello(ih: Id20) -> Handshake {
    let caps = Capabilities {
        extended: true,
        fast: true,
        dht: false,
    };
    Handshake::new(ih, Id20::new([b'E'; 20]), caps)
}

async fn dial_in(eng: &Engine, ih: Id20, encrypt: bool) -> bool {
    let sock = TcpStream::connect(("127.0.0.1", eng.peer_port()))
        .await
        .unwrap();
    let io: BoxConn = if encrypt {
        match mse::initiate(sock, &ih, b"").await {
            Ok(stream) => Box::new(stream),
            Err(_) => return false,
        }
    } else {
        Box::new(sock)
    };
    let local = hello(ih);
    let open = PeerConnection::open(io, &local, Role::Outbound);
    matches!(
        tokio::time::timeout(Duration::from_secs(5), open).await,
        Ok(Ok(_))
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn inbound_peers_are_recognised_by_their_first_bytes() {
    let fx = Fixture::new(FIXTURE.0, &[FIXTURE.1], 13);
    for (policy, plain_ok) in [(Encryption::Prefer, true), (Encryption::Require, false)] {
        let eng = engine(policy).await;
        let _t = eng.add(fx.meta(), AddOptions::default()).unwrap();
        assert!(
            dial_in(&eng, fx.info_hash, true).await,
            "{policy:?}: encrypted"
        );
        assert_eq!(inbound_encrypted(&eng).await, 1);
        assert_eq!(
            dial_in(&eng, fx.info_hash, false).await,
            plain_ok,
            "{policy:?}: plaintext"
        );
        // An exchange for a torrent we do not serve fails.
        assert!(!dial_in(&eng, Id20::new([9; 20]), true).await);
        eng.shutdown().await;
    }
    // Off does not recognise MSE at all.
    let eng = engine(Encryption::Off).await;
    let _t = eng.add(fx.meta(), AddOptions::default()).unwrap();
    assert!(dial_in(&eng, fx.info_hash, false).await);
    assert!(!dial_in(&eng, fx.info_hash, true).await);
    eng.shutdown().await;
}

/// With encryption on, a peer that trickles its first bytes and then stalls
/// holds an inbound handshake slot no longer than a plaintext one could: the
/// MSE sniff and the handshake share one deadline.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stalled_inbound_peer_is_dropped_within_one_deadline() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let eng = engine(Encryption::Prefer).await;
    let addr = SocketAddr::from(([127, 0, 0, 1], eng.peer_port()));
    let mut peer = TcpStream::connect(addr).await.unwrap();
    let start = std::time::Instant::now();
    let header = b"\x13BitTorrent protocol";
    peer.write_all(&header[..19]).await.unwrap();
    tokio::time::sleep(Duration::from_secs(6)).await;
    peer.write_all(&header[19..]).await.unwrap();
    let mut rest = [0u8; 64];
    let closed = tokio::time::timeout(Duration::from_secs(20), peer.read(&mut rest)).await;
    assert!(matches!(closed, Ok(Ok(0) | Err(_))), "{closed:?}");
    let held = start.elapsed();
    assert!(held < Duration::from_secs(10), "held the slot for {held:?}");
    eng.shutdown().await;
}
