//! Payload-cap bounds and detached magnet resolution.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::Duration;

use seedpipe_engine::{AddOptions, Engine, EngineConfig, EngineError, Link};
use seedpipe_types::SLAB_LEN;
use support::{Fixture, late_seeder};

const MIB: u64 = 1 << 20;

async fn engine(cache_bytes: u64) -> Engine {
    Engine::start(EngineConfig {
        cache_bytes,
        dht: false,
        listen: None,
        upnp: false,
        hash_threads: Some(1),
        metadata_timeout: Duration::from_secs(10),
        ..EngineConfig::default()
    })
    .await
}

fn cap(eng: &Engine) -> u64 {
    eng.pool().stats().cap * SLAB_LEN as u64
}

/// The cap rises to hold 4 pieces of a large-piece torrent, falls back to
/// `cache_bytes` when it is removed, and a torrent needing more than the
/// ceiling is refused instead of raising it (to 1 GiB with 256 MiB pieces).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn payload_cap_follows_registered_torrents_within_the_ceiling() {
    let eng = engine(8 * MIB).await;
    let small = Fixture::new(64 * 1024, &[100_000], 1);
    eng.add(small.meta(), AddOptions::default()).unwrap();
    assert_eq!(cap(&eng), 8 * MIB);

    let large = Fixture::new(16 << 20, &[1000], 2);
    let t = eng.add(large.meta(), AddOptions::default()).unwrap();
    assert_eq!(cap(&eng), 64 * MIB, "raised to 4 pieces");
    eng.remove(&t.info_hash()).await.unwrap();
    assert_eq!(
        cap(&eng),
        8 * MIB,
        "lowered once the large torrent is removed"
    );

    let huge = Fixture::new(128 << 20, &[1000], 3);
    match eng.add(huge.meta(), AddOptions::default()) {
        Err(EngineError::PieceTooLarge { piece_len, limit }) => {
            assert_eq!((piece_len, limit), (128 * MIB, 256 * MIB));
        }
        other => panic!(
            "expected PieceTooLarge, got {:?}",
            other.map(|t| t.info_hash())
        ),
    }
    assert_eq!(cap(&eng), 8 * MIB, "a refused torrent leaves the cap alone");
    assert_eq!(eng.list().len(), 1);
    eng.shutdown().await;
}

/// A caller that gives up on a magnet (an HTTP timeout) does not cancel its
/// resolution, and later calls join it instead of starting over.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn magnet_add_continues_after_the_caller_gives_up() {
    let fx = Fixture::new(64 * 1024, &[300_000], 4);
    // Silent until told, so the add cannot finish within its one poll.
    let (peer, answer) = late_seeder(&fx).await;
    let peers = vec![peer];
    let eng = engine(8 * MIB).await;
    let link = Link::parse(&fx.info_hash.as_string()).unwrap();
    let opts = AddOptions {
        peers,
        ..AddOptions::default()
    };
    // Poll once (which starts the add), then drop the call.
    let gave_up = futures::FutureExt::now_or_never(eng.add_link(&link, opts));
    assert!(gave_up.is_none(), "metadata resolved without any I/O");
    answer.notify_one();
    // Without peers these can only succeed through the first call's resolution.
    let (a, b) = tokio::join!(
        eng.add_link_with_outcome(&link, AddOptions::default()),
        eng.add_link_with_outcome(&link, AddOptions::default()),
    );
    assert_eq!(a.unwrap().0.info_hash(), fx.info_hash);
    assert_eq!(b.unwrap().0.info_hash(), fx.info_hash);
    assert_eq!(eng.list().len(), 1);
    eng.shutdown().await;
}

/// A cancelled add's task is dropped after its entry is gone, by which time a
/// new add of the same hash may have started: the new one stays listed and
/// cancellable.
#[tokio::test(flavor = "current_thread")]
async fn a_cancelled_add_leaves_a_newer_add_of_its_hash_alone() {
    let eng = engine(8 * MIB).await;
    let fx = Fixture::new(64 * 1024, &[100_000], 5);
    let link = Link::parse(&fx.info_hash.as_string()).unwrap();
    // A peer that accepts connections and never answers keeps both adds waiting.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let opts = AddOptions {
        peers: vec![silent.local_addr().unwrap()],
        ..AddOptions::default()
    };
    let start = || futures::FutureExt::now_or_never(eng.add_link(&link, opts.clone()));
    assert!(start().is_none(), "the add waits for metadata");
    // Let the first add's task run up to its first wait.
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert!(eng.cancel_add(&fx.info_hash));
    // On this thread the aborted task cannot have been dropped yet.
    assert!(start().is_none());
    assert!(eng.is_resolving(&fx.info_hash));
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert!(
        eng.is_resolving(&fx.info_hash),
        "the old task's guard removed the new add's entry"
    );
    assert_eq!(eng.add_jobs().len(), 1);
    assert!(eng.cancel_add(&fx.info_hash));
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert!(!eng.is_resolving(&fx.info_hash));
    drop(silent);
    eng.shutdown().await;
}

/// An add that keeps, joining a temporary magnet add and giving up before the
/// metadata arrives, still has the torrent kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_keeping_add_that_gives_up_still_keeps_a_joined_temporary_add() {
    let fx = Fixture::new(64 * 1024, &[300_000], 6);
    // Silent until told, so the first add still waits when the second joins.
    let (peer, answer) = late_seeder(&fx).await;
    let peers = vec![peer];
    let eng = engine(8 * MIB).await;
    let link = Link::parse(&fx.info_hash.as_string()).unwrap();
    let temporary = AddOptions {
        peers,
        temporary: true,
        ..AddOptions::default()
    };
    let first = tokio::spawn({
        let eng = eng.clone();
        let link = link.clone();
        async move {
            eng.add_link_with_details(&link, temporary, Default::default())
                .await
        }
    });
    while !eng.is_resolving(&fx.info_hash) {
        tokio::task::yield_now().await;
    }
    let gave_up = futures::FutureExt::now_or_never(eng.add_link_with_details(
        &link,
        AddOptions::default(),
        Default::default(),
    ));
    assert!(gave_up.is_none(), "metadata resolved without any I/O");
    answer.notify_one();
    let (t, _) = first.await.unwrap().unwrap();
    assert!(!t.is_temporary(), "the joining add's keep was lost");
    eng.shutdown().await;
}
