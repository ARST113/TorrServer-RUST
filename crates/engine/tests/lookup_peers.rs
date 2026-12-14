//! A magnet's torrent goes on with the peers its metadata came from.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::{net::SocketAddr, time::Duration};

use futures::StreamExt;
use seedpipe_engine::{AddOptions, Encryption, Engine, EngineConfig, Link};
use seedpipe_types::FileIdx;
use support::{Faults, Fixture, seeder};
use tokio::net::{TcpListener, TcpStream};

/// Where `seeder` can be reached exactly once: later dials are refused.
async fn once(seeder: SocketAddr) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        drop(listener);
        let mut seeder = TcpStream::connect(seeder).await.unwrap();
        let _ = tokio::io::copy_bidirectional(&mut sock, &mut seeder).await;
    });
    addr
}

/// On some networks hardly any dial gets through, so the connection that brought
/// the metadata may be the only one there is.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_magnet_plays_from_the_connection_its_metadata_came_over() {
    const LEN: u64 = 512 * 1024;
    let fx = Fixture::new(64 * 1024, &[LEN], 21);
    let peer = once(seeder(&fx, Faults::default()).await).await;
    let eng = Engine::start(EngineConfig {
        cache_bytes: 64 << 20,
        hash_threads: Some(1),
        dht: false,
        upnp: false,
        // An encrypted try would use the only connection up.
        encryption: Encryption::Off,
        metadata_timeout: Duration::from_secs(10),
        ..EngineConfig::default()
    })
    .await;
    let opts = AddOptions {
        peers: vec![peer],
        ..AddOptions::default()
    };
    let magnet = Link::Magnet {
        info_hash: fx.info_hash,
        trackers: Vec::new(),
    };
    let torrent = eng.add_link(&magnet, opts).await.unwrap();
    let mut reader = torrent.open(FileIdx(0), 0).unwrap();
    let mut len = 0;
    while let Some(frame) = tokio::time::timeout(Duration::from_secs(20), reader.next())
        .await
        .expect("stream stalled")
    {
        len += frame.expect("stream error").len() as u64;
    }
    assert_eq!(len, LEN);
    eng.shutdown().await;
}
