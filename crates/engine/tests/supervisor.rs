//! Panic containment (N5): a panicking actor is restarted, then failed; a
//! panicking peer source leaves the torrent and the engine working.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::{
    net::SocketAddr,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use futures::{StreamExt, stream::BoxStream};
use seedpipe_discovery::{PeerSource, SourceCtx};
use seedpipe_engine::{
    AddOptions, Engine, EngineConfig, EngineError, FileReader, Id20, TorrentHandle,
};
use seedpipe_types::FileIdx;
use support::{Faults, Fixture, seeder};

async fn engine() -> Engine {
    Engine::start(EngineConfig {
        dht: false,
        listen: None,
        upnp: false,
        hash_threads: Some(1),
        ..EngineConfig::default()
    })
    .await
}

async fn read_all(mut r: FileReader) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(frame) = tokio::time::timeout(Duration::from_secs(20), r.next())
        .await
        .expect("stream stalled")
    {
        out.extend_from_slice(&frame.expect("stream error"));
    }
    out
}

async fn panic_once(eng: &Engine, t: &TorrentHandle) {
    let before = eng.metrics().actor_panics.load(Ordering::Relaxed);
    t.inject_actor_panic();
    tokio::time::timeout(Duration::from_secs(5), async {
        while eng.metrics().actor_panics.load(Ordering::Relaxed) == before {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the panic was not counted");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_panicking_actor_is_restarted_and_streams_again() {
    let fx = Fixture::new(64 * 1024, &[1024 * 1024 + 77], 81);
    let eng = engine().await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers: vec![seeder(&fx, Faults::default()).await],
                ..AddOptions::default()
            },
        )
        .unwrap();
    assert_eq!(read_all(t.open(FileIdx(0), 0).unwrap()).await, *fx.data);

    // A stream open across the panic ends with an error instead of hanging.
    let mut open = t.open(FileIdx(0), 0).unwrap();
    panic_once(&eng, &t).await;
    let ended = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match open.next().await {
                Some(Ok(_)) => {}
                other => return other,
            }
        }
    })
    .await
    .expect("a stream across the panic hangs");
    assert!(matches!(ended, Some(Err(_)) | None));

    // The restarted actor fetches from the swarm again.
    assert_eq!(t.status().error, None);
    assert_eq!(read_all(t.open(FileIdx(0), 0).unwrap()).await, *fx.data);
    eng.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_actor_that_keeps_panicking_leaves_the_torrent_failed() {
    let fx = Fixture::new(64 * 1024, &[256 * 1024], 82);
    let eng = engine().await;
    let t = eng.add(fx.meta(), AddOptions::default()).unwrap();
    for _ in 0..3 {
        panic_once(&eng, &t).await;
        assert!(t.open(FileIdx(0), 0).is_ok(), "restarted");
    }
    panic_once(&eng, &t).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while t.status().error.is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the torrent never failed");
    assert_eq!(eng.metrics().actor_panics.load(Ordering::Relaxed), 4);
    assert!(t.status().error.unwrap().contains("injected actor panic"));
    assert!(matches!(
        t.open(FileIdx(0), 0),
        Err(EngineError::Internal(_))
    ));
    assert!(matches!(
        t.prebuffer(FileIdx(0), 0, 5.0),
        Err(EngineError::Internal(_))
    ));

    // The engine itself is fine: the failed torrent can be removed and re-added.
    eng.remove(&fx.info_hash).await.unwrap();
    let t = eng.add(fx.meta(), AddOptions::default()).unwrap();
    assert_eq!(t.status().error, None);
    assert!(t.open(FileIdx(0), 0).is_ok());
    eng.shutdown().await;
}

/// Panics when started, or when its stream is first polled.
struct PanickingSource {
    in_start: bool,
}

impl PeerSource for PanickingSource {
    fn start(&self, _: Id20, _: SourceCtx) -> BoxStream<'static, SocketAddr> {
        assert!(!self.in_start, "injected source panic in start");
        futures::stream::poll_fn(|_| panic!("injected source panic in poll")).boxed()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_panicking_peer_source_does_not_stop_the_torrent() {
    let fx = Fixture::new(64 * 1024, &[512 * 1024], 83);
    let eng = engine().await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers: vec![seeder(&fx, Faults::default()).await],
                sources: vec![
                    Arc::new(PanickingSource { in_start: true }),
                    Arc::new(PanickingSource { in_start: false }),
                ],
                ..AddOptions::default()
            },
        )
        .unwrap();
    assert_eq!(read_all(t.open(FileIdx(0), 0).unwrap()).await, *fx.data);
    assert_eq!(eng.metrics().actor_panics.load(Ordering::Relaxed), 0);
    eng.shutdown().await;
}
