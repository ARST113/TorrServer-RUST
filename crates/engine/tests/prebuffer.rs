//! Prebuffer sessions and playback health against loopback seeders (DESIGN §9).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::{Duration, Instant};

use futures::StreamExt;
use seedpipe_engine::{
    AddOptions, Engine, EngineConfig, FileReader, PrebufferStatus, StreamHealth, TorrentHandle,
};
use seedpipe_types::FileIdx;
use support::{Faults, Fixture, late_seeder, pattern, seeder};

const MIB: u64 = 1 << 20;

async fn engine(lease: Duration) -> Engine {
    Engine::start(EngineConfig {
        cache_bytes: 64 << 20,
        hash_threads: Some(2),
        dht: false,
        listen: None,
        upnp: false,
        // Short, so a reader nobody polls would be paused during the test if the
        // engine treated a prebuffer like an idle player.
        pause_after: Duration::from_millis(300),
        prebuffer_lease: lease,
        ..EngineConfig::default()
    })
    .await
}

async fn add(eng: &Engine, fx: &Fixture) -> TorrentHandle {
    let peers = vec![
        seeder(fx, Faults::default()).await,
        seeder(fx, Faults::default()).await,
    ];
    eng.add(
        fx.meta(),
        AddOptions {
            peers,
            ..AddOptions::default()
        },
    )
    .unwrap()
}

async fn wait_for<T>(what: &str, secs: u64, mut f: impl FnMut() -> Option<T>) -> T {
    let until = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < until, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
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

fn prebuffers(t: &TorrentHandle) -> usize {
    t.stream_statuses().iter().filter(|s| s.prebuffer).count()
}

/// A WebM head that says the media lasts `secs`, padded with pattern bytes.
fn webm(len: usize, secs: f64) -> Vec<u8> {
    let mut v = vec![0x1A, 0x45, 0xDF, 0xA3, 0x87, 0x42, 0x82, 0x84];
    v.extend_from_slice(b"webm");
    v.extend_from_slice(&[0x18, 0x53, 0x80, 0x67, 0xFF]); // Segment, unknown size
    v.extend_from_slice(&[0x15, 0x49, 0xA9, 0x66, 0x8B, 0x44, 0x89, 0x88]); // Info, Duration
    v.extend_from_slice(&(secs * 1000.0).to_be_bytes());
    v.extend_from_slice(&[0x1F, 0x43, 0xB6, 0x75, 0xFF]); // Cluster
    let pad = pattern(len - v.len(), 3);
    v.extend(pad);
    v
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn prebuffer_fills_its_target_and_its_lease_expires() {
    let len = 40 * MIB;
    let fx = Fixture::new(256 * 1024, &[len], 7);
    let eng = engine(Duration::from_secs(2)).await;
    let (first_peer, first_gate) = late_seeder(&fx).await;
    let (second_peer, second_gate) = late_seeder(&fx).await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers: vec![first_peer, second_peer],
                ..AddOptions::default()
            },
        )
        .unwrap();

    let first = t.prebuffer(FileIdx(0), 0, 10.0).unwrap();
    assert_eq!(first.start, 0);
    assert!(!first.ready, "nothing is cached yet: {first:?}");
    assert!(first.target_bytes >= MIB && first.ready_bytes < first.target_bytes);
    assert_eq!(first.health, StreamHealth::Unknown);
    // Idempotent: one session per file.
    t.prebuffer(FileIdx(0), 0, 10.0).unwrap();
    assert_eq!(prebuffers(&t), 1);

    // Let the seeders serve only after checking the empty-cache state.
    first_gate.notify_one();
    second_gate.notify_one();
    let mut seen = vec![first.ready_bytes];
    let done: PrebufferStatus = wait_for("the prebuffer target", 20, || {
        let s = t.prebuffer_status(FileIdx(0)).unwrap();
        seen.push(s.ready_bytes);
        s.ready.then_some(s)
    })
    .await;
    assert_eq!(done.ready_bytes, done.target_bytes);
    assert!(
        seen.windows(2).all(|w| w[0] <= w[1]),
        "ready bytes only grow"
    );
    // Unknown media rate: 10 s at 1 MB/s, within the protected readahead.
    assert!(done.target_bytes <= 10_000_000, "{done:?}");
    assert_eq!(done.eta, None);

    // Never paused although nothing reads it; it stays listed as a prebuffer.
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let st = t.status();
    let pb: Vec<_> = st.streams.iter().filter(|s| s.prebuffer).collect();
    assert_eq!(pb.len(), 1);
    assert!(!pb[0].paused, "a prebuffer is not an idle player");
    assert_eq!(pb[0].served, 0);
    assert_eq!(
        t.counters()
            .readers_paused
            .load(std::sync::atomic::Ordering::Relaxed),
        0
    );
    let ready = t.prebuffer_status(FileIdx(0)).unwrap();
    assert!(ready.ready, "still warm: {ready:?}");

    // No calls for the lease (2 s): the session ends.
    wait_for("the lease to expire", 10, || {
        (prebuffers(&t) == 0).then_some(())
    })
    .await;
    assert!(t.prebuffer_status(FileIdx(0)).is_none());
    assert_eq!(t.status().health, StreamHealth::Unknown);

    // Bad requests.
    assert!(t.prebuffer(FileIdx(1), 0, 10.0).is_err());
    assert!(t.prebuffer(FileIdx(0), len, 10.0).is_err());
    eng.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn player_takes_over_a_prebuffer() {
    let fx = Fixture::new(256 * 1024, &[24 * MIB, 24 * MIB], 11);
    let eng = engine(Duration::from_secs(60)).await;
    let t = add(&eng, &fx).await;

    // A player starting inside the warm range ends the session at once.
    t.prebuffer(FileIdx(0), MIB, 5.0).unwrap();
    wait_for("prebuffer", 20, || {
        t.prebuffer_status(FileIdx(0))
            .and_then(|s| s.ready.then_some(()))
    })
    .await;
    let player = t.open(FileIdx(0), MIB).unwrap();
    wait_for("the handoff", 3, || {
        t.prebuffer_status(FileIdx(0)).is_none().then_some(())
    })
    .await;
    let streams = t.stream_statuses();
    assert_eq!(streams.len(), 1);
    assert!(!streams[0].prebuffer);
    let got = read_all(player).await;
    assert!(
        got[..] == fx.data[MIB as usize..24 * MIB as usize],
        "bytes differ"
    );

    // A player elsewhere in the file (a tail probe) ends it a few seconds later.
    let base = fx.file_offset(1) as usize;
    t.prebuffer(FileIdx(1), 0, 5.0).unwrap();
    let tail = t.open(FileIdx(1), 23 * MIB).unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(
        t.prebuffer_status(FileIdx(1)).is_some(),
        "an unrelated read does not end the session at once"
    );
    let got = read_all(tail).await;
    assert!(got[..] == fx.data[base + 23 * MIB as usize..base + 24 * MIB as usize]);
    // Status polls keep the lease, but not past the handoff deadline.
    wait_for("the handoff deadline", 10, || {
        t.prebuffer_status(FileIdx(1)).is_none().then_some(())
    })
    .await;

    // Cancel.
    t.prebuffer(FileIdx(1), 0, 5.0).unwrap();
    assert_eq!(prebuffers(&t), 1);
    t.cancel_prebuffer(FileIdx(1));
    assert!(t.prebuffer_status(FileIdx(1)).is_none());
    assert_eq!(prebuffers(&t), 0);
    eng.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn probed_media_rate_sizes_the_target() {
    let len = 40 * MIB;
    let secs = 20.0;
    let fx = Fixture::with_data(
        256 * 1024,
        &[("movie.webm".to_string(), len)],
        webm(len as usize, secs),
    );
    let eng = engine(Duration::from_secs(60)).await;
    let t = add(&eng, &fx).await;
    let needed = (len as f64 / secs) as u64; // ~2.1 MB/s
    t.prebuffer(FileIdx(0), 0, 3.0).unwrap();
    let s = wait_for("the probe", 20, || {
        t.prebuffer_status(FileIdx(0))
            .filter(|s| s.needed_bps.is_some())
    })
    .await;
    assert_eq!(s.needed_bps, Some(needed));
    assert_eq!(s.target_bytes, (3.0 * needed as f64) as u64);
    let s = wait_for("prebuffer", 20, || {
        t.prebuffer_status(FileIdx(0)).filter(|s| s.ready)
    })
    .await;
    assert_eq!(s.ready_bytes, s.target_bytes);
    let st = t.stream_statuses();
    assert_eq!(st[0].needed_bps, Some(needed));
    // After the warm-up, a filled buffer is healthy.
    let healthy = wait_for("a verdict", 15, || {
        let s = t.prebuffer_status(FileIdx(0))?;
        (s.health != StreamHealth::Unknown).then_some(s.health)
    })
    .await;
    assert_eq!(healthy, StreamHealth::Ok);
    assert_eq!(t.status().health, StreamHealth::Ok);
    eng.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stream_starting_mid_file_still_probes_the_head() {
    // The prober needs the first 2 MiB; a session warming the middle of the file
    // never reads them, so the engine has to fetch them for it.
    let len = 40 * MIB;
    let secs = 20.0;
    let fx = Fixture::with_data(
        256 * 1024,
        &[("movie.webm".to_string(), len)],
        webm(len as usize, secs),
    );
    let eng = engine(Duration::from_secs(60)).await;
    let t = add(&eng, &fx).await;
    let needed = (len as f64 / secs) as u64;
    t.prebuffer(FileIdx(0), 20 * MIB, 3.0).unwrap();
    let s = wait_for("the probe of a head nobody reads", 20, || {
        t.prebuffer_status(FileIdx(0))
            .filter(|s| s.needed_bps.is_some())
    })
    .await;
    assert_eq!(s.needed_bps, Some(needed));
    assert_eq!(s.start, 20 * MIB);
    eng.shutdown().await;
}

/// A WebM head lasting `secs` whose SeekHead puts the Cues at file offset `cues`,
/// followed by Tags `cues_len` bytes later.
fn webm_with_cues(len: usize, secs: f64, cues: u64, cues_len: u64) -> Vec<u8> {
    let mut v = vec![0x1A, 0x45, 0xDF, 0xA3, 0x87, 0x42, 0x82, 0x84];
    v.extend_from_slice(b"webm");
    v.extend_from_slice(&[0x18, 0x53, 0x80, 0x67, 0xFF]); // Segment, unknown size
    let data = v.len() as u64;
    let seek = |id: [u8; 4], at: u64| {
        let mut s = vec![0x4D, 0xBB, 0x8E, 0x53, 0xAB, 0x84];
        s.extend_from_slice(&id);
        s.extend_from_slice(&[0x53, 0xAC, 0x84]);
        s.extend_from_slice(&((at - data) as u32).to_be_bytes());
        s
    };
    v.extend_from_slice(&[0x11, 0x4D, 0x9B, 0x74, 0xA2]); // SeekHead
    v.extend(seek([0x1C, 0x53, 0xBB, 0x6B], cues));
    v.extend(seek([0x12, 0x54, 0xC3, 0x67], cues + cues_len)); // Tags
    v.extend_from_slice(&[0x15, 0x49, 0xA9, 0x66, 0x8B, 0x44, 0x89, 0x88]); // Info, Duration
    v.extend_from_slice(&(secs * 1000.0).to_be_bytes());
    v.extend_from_slice(&[0x1F, 0x43, 0xB6, 0x75, 0xFF]); // Cluster
    let pad = pattern(len - v.len(), 3);
    v.extend(pad);
    v
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_cues_a_seek_head_points_to_are_fetched_at_open() {
    // A player reads the Cues right after the head; the engine fetches them
    // before the player asks, although the stream is nowhere near them.
    // Past what the 64 MiB cache lets a readahead reach.
    let len = 160 * MIB;
    let secs = 80.0;
    let cues = 150 * MIB + 4096;
    let fx = Fixture::with_data(
        256 * 1024,
        &[("movie.webm".to_string(), len)],
        webm_with_cues(len as usize, secs, cues, 300 * 1024),
    );
    let eng = engine(Duration::from_secs(60)).await;
    let t = add(&eng, &fx).await;
    t.prebuffer(FileIdx(0), 0, 1.0).unwrap();
    let first = seedpipe_types::PieceIdx((cues / (256 * 1024)) as u32);
    let last = seedpipe_types::PieceIdx(((cues + 300 * 1024 - 1) / (256 * 1024)) as u32);
    wait_for("the Cues", 20, || {
        (t.has_piece(first) && t.has_piece(last)).then_some(())
    })
    .await;
    // Not the readahead: the piece before the Cues is not fetched.
    assert!(!t.has_piece(seedpipe_types::PieceIdx(first.0 - 1)));
    eng.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn peek_does_not_hold_the_lease_and_a_repost_clears_the_handoff() {
    let fx = Fixture::new(256 * 1024, &[24 * MIB, 24 * MIB], 13);
    let eng = engine(Duration::from_secs(2)).await;
    let t = add(&eng, &fx).await;

    // Peeking every 100 ms does not keep an abandoned session alive.
    let first = t.prebuffer(FileIdx(0), 0, 5.0).unwrap();
    let peeked = t.prebuffer_peek(FileIdx(0)).unwrap();
    assert_eq!((peeked.file, peeked.start), (first.file, first.start));
    assert!(t.prebuffer_peek(FileIdx(1)).is_none());
    wait_for("the lease to expire under peeks", 10, || {
        t.prebuffer_peek(FileIdx(0)).is_none().then_some(())
    })
    .await;
    assert_eq!(prebuffers(&t), 0);

    // A player elsewhere in file 1 sets the handoff deadline (5 s); asking for the
    // session again clears it, so the session outlives that deadline.
    t.prebuffer(FileIdx(1), 0, 5.0).unwrap();
    let tail = t.open(FileIdx(1), 23 * MIB).unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    t.prebuffer(FileIdx(1), 0, 5.0).unwrap();
    let until = Instant::now() + Duration::from_millis(6500);
    while Instant::now() < until {
        assert!(
            t.prebuffer_status(FileIdx(1)).is_some(),
            "a re-asked session ended at the old handoff deadline"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    drop(tail);
    t.cancel_prebuffer(FileIdx(1));
    eng.shutdown().await;
}
