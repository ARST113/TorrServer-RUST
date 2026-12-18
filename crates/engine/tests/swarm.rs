//! Fake-swarm integration (DESIGN §13.4): the real engine against loopback seeders.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::{Duration, Instant};

use futures::StreamExt;
use seedpipe_engine::{AddOptions, Engine, EngineConfig, FileReader, Link};
use seedpipe_types::FileIdx;
use support::{Faults, Fixture, late_seeder, seeder, stalling_seeder};

async fn read_all(mut r: FileReader) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let asked = std::time::Instant::now();
        let next = tokio::time::timeout(Duration::from_secs(20), r.next())
            .await
            .expect("stream stalled");
        // The timeout polls the stream once more when it fires, which can
        // rescue a reader whose wakeup was lost: a frame that took this long
        // is a stall all the same.
        let waited = asked.elapsed();
        assert!(
            waited < Duration::from_secs(15),
            "stream stalled for {waited:?}"
        );
        let Some(frame) = next else { break };
        out.extend_from_slice(&frame.expect("stream error"));
    }
    out
}

async fn engine(cache: u64) -> Engine {
    let mut cfg = EngineConfig {
        cache_bytes: cache,
        hash_threads: Some(2),
        ..EngineConfig::default()
    };
    if let Some(ms) = std::env::var("SEEDPIPE_TEST_LINGER_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        cfg.sched.reader_linger = ms * 1000;
    }
    Engine::start(cfg).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_reads_one_file_exactly() {
    let fx = Fixture::new(256 * 1024, &[5 * 1024 * 1024 + 12_345], 1);
    let peers = vec![
        seeder(&fx, Faults::default()).await,
        seeder(&fx, Faults::default()).await,
    ];
    let eng = engine(64 << 20).await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers,
                ..AddOptions::default()
            },
        )
        .unwrap();
    let got = read_all(t.open(FileIdx(0), 0).unwrap()).await;
    assert_eq!(got.len(), fx.data.len());
    assert!(got == *fx.data, "bytes differ");
    eng.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_bytes_exact_random_ranges() {
    // A small cache forces eviction while ranges jump around.
    let cache = std::env::var("SEEDPIPE_TEST_CACHE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2u64 << 20);
    bytes_exact_random_ranges(cache).await;
}

/// Caches below keep-behind + critical span (2 MiB + 1 MiB), down to the 4 pieces R3
/// allows: a backward seek into kept pieces once stalled the reader for good.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_bytes_exact_random_ranges_small_caches() {
    for cache in [1u64 << 20, 512 << 10, 256 << 10] {
        bytes_exact_random_ranges(cache).await;
    }
}

async fn bytes_exact_random_ranges(cache: u64) {
    let files = [700_000u64, 0, 3 * 1024 * 1024 + 7, 1, 2 * 1024 * 1024];
    let fx = Fixture::new(64 * 1024, &files, 2);
    let mut peers = Vec::new();
    for _ in 0..3 {
        peers.push(seeder(&fx, Faults::default()).await);
    }
    let eng = engine(cache).await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers,
                ..AddOptions::default()
            },
        )
        .unwrap();
    let mut x = 0x1234_5678_u64;
    for i in 0..60 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let f = (x % files.len() as u64) as usize;
        let len = files[f];
        let start = if len == 0 { 0 } else { (x >> 8) % len };
        let end = (start + 1 + (x >> 24) % (600_000)).min(len);
        let r = t.open_range(FileIdx(f as u32), start, end).unwrap();
        let began = Instant::now();
        let got = read_all(r).await;
        if std::env::var_os("SEEDPIPE_TEST_VERBOSE").is_some() {
            println!("range {i}: {} bytes in {:?}", end - start, began.elapsed());
        }
        let base = fx.file_offset(f) as usize;
        assert_eq!(
            got,
            fx.data[base + start as usize..base + end as usize],
            "cache {cache}, range {i}: file {f} {start}..{end}"
        );
    }
    let s = eng.pool().stats();
    assert!(s.used <= s.cap + 4, "used {} cap {}", s.used, s.cap);
    eng.shutdown().await;
    let s = eng.pool().stats();
    assert_eq!(
        (s.used, s.live),
        (0, 0),
        "everything returned after shutdown"
    );
}

/// Two and three players stream whole files at once in small caches. Each reader's
/// protection fits in the cap, but together (with throttled moves leaving the
/// scheduler's positions behind the players') they once filled it and stalled.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_concurrent_readers_in_small_caches() {
    let files = [4u64 << 20, 4 << 20, 4 << 20];
    let fx = Fixture::new(64 * 1024, &files, 2);
    for n in [2usize, 3] {
        for cache in [512u64 << 10, 1 << 20, 2 << 20] {
            let mut peers = Vec::new();
            for _ in 0..3 {
                peers.push(seeder(&fx, Faults::default()).await);
            }
            let eng = engine(cache).await;
            let t = eng
                .add(
                    fx.meta(),
                    AddOptions {
                        peers,
                        ..AddOptions::default()
                    },
                )
                .unwrap();
            let reads: Vec<_> = (0..n)
                .map(|f| {
                    let r = t.open_range(FileIdx(f as u32), 0, files[f]).unwrap();
                    tokio::spawn(read_all(r))
                })
                .collect();
            for (f, h) in reads.into_iter().enumerate() {
                let got = h.await.unwrap();
                let base = fx.file_offset(f) as usize;
                assert!(
                    got == fx.data[base..base + files[f] as usize],
                    "{n} readers, cache {cache}: file {f} differs"
                );
            }
            eng.shutdown().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_corrupt_peer_dropped_bytes_correct() {
    let fx = Fixture::new(64 * 1024, &[1024 * 1024], 3);
    let peers = vec![
        seeder(
            &fx,
            Faults {
                corrupt_piece: Some(3),
                ..Faults::default()
            },
        )
        .await,
        seeder(&fx, Faults::default()).await,
    ];
    let eng = engine(16 << 20).await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers,
                ..AddOptions::default()
            },
        )
        .unwrap();
    let got = read_all(t.open(FileIdx(0), 0).unwrap()).await;
    assert!(got == *fx.data, "bytes differ");
    eng.shutdown().await;
}

/// A ban for bad data covers the listen address of a peer we dialled, not its
/// IP: a good seeder on the same IP as a banned corrupt one (another client on
/// that host, a NAT, here loopback) still serves us after the ban. The good
/// seeder's dial is in flight at the ban, so this covers the actor's check when
/// the peer joins; the connector's filter on new dials uses the same
/// `BanList::refuses` (unit-tested in `banlist.rs`) and is not exercised here.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_ban_spares_a_good_peer_on_the_same_ip() {
    let fx = Fixture::new(64 * 1024, &[1024 * 1024], 31);
    let corrupt = seeder(
        &fx,
        Faults {
            corrupt_piece: Some(3),
            ..Faults::default()
        },
    )
    .await;
    // Dialled with the corrupt one, but it answers only after the ban.
    let (good, open) = late_seeder(&fx).await;
    assert_eq!(corrupt.ip(), good.ip());
    let eng = engine(16 << 20).await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers: vec![corrupt, good],
                ..AddOptions::default()
            },
        )
        .unwrap();
    let reader = tokio::spawn(read_all(t.open(FileIdx(0), 0).unwrap()));
    let banned = || {
        t.counters()
            .banned_ips
            .load(std::sync::atomic::Ordering::Relaxed)
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        while banned() == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the corrupt seeder is banned");
    assert!(
        t.status().peers <= 1,
        "only the corrupt seeder connected so far"
    );
    open.notify_one();
    let got = reader.await.unwrap();
    assert!(got == *fx.data, "bytes differ");
    assert_eq!(banned(), 1, "the good seeder is not banned");
    // Not `status().peers`: the banned peer keeps its slot until its task ends,
    // which may be after the read.
    let open_peers = t
        .counters()
        .peers_open
        .load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(open_peers, 1, "the good seeder stays connected");
    eng.shutdown().await;
}

/// CORE-9 smart-ban: a peer whose blocks were in a failed piece is banned once a
/// re-download verifies and shows its copy was bad, after a single failure (the
/// strike rule needs two sole-source failures).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_smart_bans_the_sender_of_bad_blocks() {
    let fx = Fixture::new(64 * 1024, &[1024 * 1024], 14);
    let peers = vec![
        seeder(
            &fx,
            Faults {
                corrupt_once: Some(3),
                ..Faults::default()
            },
        )
        .await,
    ];
    let eng = engine(16 << 20).await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers,
                ..AddOptions::default()
            },
        )
        .unwrap();
    // Piece 3 only: it fails once, then verifies from the same peer.
    let range = 3 * 64 * 1024..4 * 64 * 1024;
    let got = read_all(t.open_range(FileIdx(0), range.start, range.end).unwrap()).await;
    assert!(got == fx.data[range.start as usize..range.end as usize]);
    assert_eq!(t.status().pieces_failed, 1);
    let banned = || {
        t.counters()
            .banned_ips
            .load(std::sync::atomic::Ordering::Relaxed)
    };
    // Readers wake on the publish; the verdict follows in the same actor turn.
    tokio::time::timeout(Duration::from_secs(3), async {
        while banned() == 0 || t.status().peers > 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the sender of the bad copy is banned and disconnected");
    assert_eq!(banned(), 1);
    assert_eq!(t.status().pieces_failed, 1, "after a single failure");
    eng.shutdown().await;
}

/// Loopback throughput with 20 seeders (DESIGN §12: >= 150 MB/s on Apple silicon).
/// Gated on release builds: `cargo test -p seedpipe-engine --release -- --ignored`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "throughput gate; run in release"]
async fn it_loopback_throughput() {
    let fx = Fixture::new(2 * 1024 * 1024, &[400 * 1024 * 1024], 4);
    let mut peers = Vec::new();
    for _ in 0..20 {
        peers.push(seeder(&fx, Faults::default()).await);
    }
    let eng = engine(64 << 20).await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers,
                ..AddOptions::default()
            },
        )
        .unwrap();
    let mut r = t.open(FileIdx(0), 0).unwrap();
    let start = Instant::now();
    let mut n = 0usize;
    let mut off = 0usize;
    while let Some(frame) = r.next().await {
        let frame = frame.unwrap();
        assert_eq!(&frame[..], &fx.data[off..off + frame.len()]);
        off += frame.len();
        n += frame.len();
    }
    let secs = start.elapsed().as_secs_f64();
    let mbps = n as f64 / secs / 1e6;
    let received = t
        .counters()
        .bytes_received
        .load(std::sync::atomic::Ordering::Relaxed);
    println!("loopback: {n} bytes in {secs:.2} s = {mbps:.1} MB/s; received {received}");
    support::bench_record(
        "loopback_throughput.ns_per_mib",
        (secs * 1e9 / (n as f64 / f64::from(1 << 20))) as u64,
    );
    assert!(received >= n as u64, "bytes came over the wire");
    assert_eq!(n, fx.data.len());
    eng.shutdown().await;
}

/// Seeks by re-opening (as players do), with the cache full of the previous
/// reader's readahead. Each seek must start quickly even though the closed reader
/// lingers.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_seek_by_reopen_with_full_cache() {
    let fx = Fixture::new(256 * 1024, &[48 * 1024 * 1024], 5);
    let mut peers = Vec::new();
    for _ in 0..4 {
        peers.push(seeder(&fx, Faults::default()).await);
    }
    let eng = engine(8 << 20).await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers,
                ..AddOptions::default()
            },
        )
        .unwrap();
    let len = fx.data.len() as u64;
    let mut x = 0x9e37_79b9_u64;
    let mut worst = Duration::ZERO;
    let mut times = Vec::new();
    for i in 0..30 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let start = (x % (len - 1024 * 1024)) & !0xfff;
        let mut r = t.open(FileIdx(0), start).unwrap();
        let began = Instant::now();
        // Read 1 MiB, then let readahead fill the cache before the next seek.
        let mut got = 0usize;
        while got < 1024 * 1024 {
            let f = tokio::time::timeout(Duration::from_secs(20), r.next())
                .await
                .expect("stalled")
                .expect("ended early")
                .expect("stream error");
            assert_eq!(
                &f[..],
                &fx.data[start as usize + got..start as usize + got + f.len()]
            );
            got += f.len();
        }
        let took = began.elapsed();
        worst = worst.max(took);
        times.push(took);
        if std::env::var_os("SEEDPIPE_TEST_VERBOSE").is_some() {
            println!("seek {i}: first MiB in {took:?}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        drop(r);
    }
    times.sort();
    println!(
        "seek by reopen: p50 {:?} max {:?}",
        times[times.len() / 2],
        worst
    );
    assert!(worst < Duration::from_secs(2), "a seek stalled: {worst:?}");
    eng.shutdown().await;
}

/// A magnet (here: a bare info hash) resolves from peers over ut_metadata, then the
/// same peers serve the file.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_magnet_resolves_from_peers() {
    let fx = Fixture::new(64 * 1024, &[300_000, 500_000], 6);
    let peers = vec![
        seeder(&fx, Faults::default()).await,
        seeder(&fx, Faults::default()).await,
    ];
    let eng = Engine::start(EngineConfig {
        dht: false,
        metadata_timeout: Duration::from_secs(10),
        ..EngineConfig::default()
    })
    .await;
    let link = Link::parse(&fx.info_hash.as_string()).unwrap();
    let t = eng
        .add_link(
            &link,
            AddOptions {
                peers,
                ..AddOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(t.meta().files.len(), 2);
    let got = read_all(t.open(FileIdx(1), 0).unwrap()).await;
    assert!(got == fx.data[300_000..], "bytes differ");
    let again = eng.add_link(&link, AddOptions::default()).await.unwrap();
    assert_eq!(
        again.info_hash(),
        t.info_hash(),
        "adding twice returns the same torrent"
    );
    eng.shutdown().await;
}

/// A player that stops reading for `pause_after` is Paused; polling again resumes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_paused_reader_resumes() {
    let fx = Fixture::new(64 * 1024, &[4 * 1024 * 1024], 7);
    let peers = vec![seeder(&fx, Faults::default()).await];
    let eng = Engine::start(EngineConfig {
        pause_after: Duration::from_millis(500),
        ..EngineConfig::default()
    })
    .await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers,
                ..AddOptions::default()
            },
        )
        .unwrap();
    let mut r = t.open(FileIdx(0), 0).unwrap();
    let first = r.next().await.unwrap().unwrap();
    let paused = || {
        t.counters()
            .readers_paused
            .load(std::sync::atomic::Ordering::Relaxed)
    };
    let began = Instant::now();
    while paused() == 0 {
        assert!(began.elapsed() < Duration::from_secs(5), "never paused");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut got = first.to_vec();
    got.extend_from_slice(&read_all(r).await);
    assert!(got == *fx.data, "bytes after resume");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(paused(), 0, "resumed, then closed");
    eng.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_sleeps_after_last_reader_and_reopens_from_known_peers() {
    let fx = Fixture::new(256 * 1024, &[4 * 1024 * 1024], 72);
    let peer = seeder(&fx, Faults::default()).await;
    let eng = Engine::start(EngineConfig {
        dht: false,
        listen: None,
        ..EngineConfig::default()
    })
    .await;
    let torrent = eng
        .add(
            fx.meta(),
            AddOptions {
                peers: vec![peer],
                ..AddOptions::default()
            },
        )
        .unwrap();
    assert_eq!(
        read_all(torrent.open(FileIdx(0), 0).unwrap()).await,
        *fx.data
    );
    assert!(torrent.status().pieces_resident > 0);

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let status = torrent.status();
            if status.peers == 0 && status.pieces_resident == 0 && eng.pool().stats().used == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("last reader should release pieces and peer connections");

    let mut readers = (0..12)
        .map(|_| torrent.open_range(FileIdx(0), 0, 64 * 1024).unwrap())
        .collect::<Vec<_>>();
    let first = tokio::time::timeout(Duration::from_millis(800), async {
        futures::future::join_all(readers.iter_mut().map(StreamExt::next)).await
    })
    .await
    .expect("concurrent reopen should wake and reconnect promptly");
    for frame in first {
        assert_eq!(frame.unwrap().unwrap().as_ref(), &fx.data[..64 * 1024]);
    }
    assert_eq!(torrent.status().peers, 1);
    eng.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_paused_reader_allows_sleep_and_can_resume() {
    let fx = Fixture::new(256 * 1024, &[4 * 1024 * 1024], 73);
    let peer = seeder(&fx, Faults::default()).await;
    let eng = Engine::start(EngineConfig {
        pause_after: Duration::from_millis(100),
        sleep_after: Duration::from_millis(100),
        keep_warm: Duration::from_millis(100),
        dht: false,
        listen: None,
        ..EngineConfig::default()
    })
    .await;
    let torrent = eng
        .add(
            fx.meta(),
            AddOptions {
                peers: vec![peer],
                ..AddOptions::default()
            },
        )
        .unwrap();
    let mut reader = torrent.open(FileIdx(0), 0).unwrap();
    let mut got = reader.next().await.unwrap().unwrap().to_vec();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !torrent.status().asleep {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("paused reader should allow sleep after keep_warm");
    let status = torrent.status();
    assert_eq!(status.peers, 0, "asleep: peers closed");
    assert!(
        status.pieces_resident > 0,
        "the paused reader's critical piece survives the sleep"
    );
    got.extend_from_slice(&read_all(reader).await);
    assert_eq!(got, *fx.data);
    eng.remove(&fx.info_hash).await.unwrap();
    assert!(torrent.open(FileIdx(0), 0).is_err());
    eng.shutdown().await;
}

/// CORE-1: a paused player keeps its torrent warm: peers stay connected and the
/// critical piece stays in memory well past `sleep_after`, and it resumes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_paused_reader_keeps_peers_and_buffer_warm() {
    let fx = Fixture::new(256 * 1024, &[4 * 1024 * 1024], 74);
    let peer = seeder(&fx, Faults::default()).await;
    let eng = Engine::start(EngineConfig {
        pause_after: Duration::from_millis(100),
        sleep_after: Duration::from_millis(100),
        dht: false,
        listen: None,
        ..EngineConfig::default()
    })
    .await;
    let torrent = eng
        .add(
            fx.meta(),
            AddOptions {
                peers: vec![peer],
                ..AddOptions::default()
            },
        )
        .unwrap();
    let mut reader = torrent.open(FileIdx(0), 0).unwrap();
    let mut got = reader.next().await.unwrap().unwrap().to_vec();
    tokio::time::timeout(Duration::from_secs(3), async {
        while torrent
            .counters()
            .readers_paused
            .load(std::sync::atomic::Ordering::Relaxed)
            == 0
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("reader pauses");
    tokio::time::sleep(Duration::from_millis(800)).await;
    let status = torrent.status();
    assert!(!status.asleep, "a paused player keeps the torrent warm");
    assert_eq!(status.peers, 1, "its peer stays connected");
    assert!(status.pieces_resident > 0, "its buffer stays in memory");
    got.extend_from_slice(&read_all(reader).await);
    assert_eq!(got, *fx.data);
    eng.shutdown().await;
}

/// While every player is paused, only the best few peers stay connected (the
/// rest are dropped and not redialled); a resume fills up to the target again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_paused_reader_keeps_only_its_best_peers() {
    let fx = Fixture::new(256 * 1024, &[4 * 1024 * 1024], 76);
    let mut peers = Vec::new();
    for _ in 0..12 {
        peers.push(seeder(&fx, Faults::default()).await);
    }
    let eng = Engine::start(EngineConfig {
        pause_after: Duration::from_millis(300),
        sleep_after: Duration::from_millis(100),
        dht: false,
        listen: None,
        ..EngineConfig::default()
    })
    .await;
    let torrent = eng
        .add(
            fx.meta(),
            AddOptions {
                peers,
                ..AddOptions::default()
            },
        )
        .unwrap();
    let mut reader = torrent.open(FileIdx(0), 0).unwrap();
    let mut got = reader.next().await.unwrap().unwrap().to_vec();
    tokio::time::timeout(Duration::from_secs(5), async {
        while torrent.status().peers < 12 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("all peers connect");
    let paused = || {
        torrent
            .counters()
            .readers_paused
            .load(std::sync::atomic::Ordering::Relaxed)
    };
    tokio::time::timeout(Duration::from_secs(3), async {
        while paused() == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("reader pauses");
    tokio::time::timeout(Duration::from_secs(3), async {
        while torrent.status().peers > 8 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("a paused torrent keeps at most 8 peers");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let status = torrent.status();
    assert!(!status.asleep);
    assert!(
        (1..=8).contains(&status.peers),
        "no redial past the warm set: {}",
        status.peers
    );
    got.extend_from_slice(&read_all(reader).await);
    assert_eq!(got, *fx.data);
    eng.shutdown().await;
}

/// The warm trim drops connections that have not joined yet first: they are
/// unmeasured, and counting them against the scheduler's ranking would drop a
/// measured seeder for each one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_paused_trim_drops_unjoined_connections_first() {
    use std::sync::atomic::Ordering;
    let fx = Fixture::new(256 * 1024, &[4 * 1024 * 1024], 77);
    let mut peers = Vec::new();
    for _ in 0..12 {
        peers.push(seeder(&fx, Faults::default()).await);
    }
    let mut silent = Vec::new();
    for _ in 0..4 {
        let (addr, open) = support::silent_peer(&fx).await;
        peers.push(addr);
        silent.push(open);
    }
    let silent_open = || {
        silent
            .iter()
            .map(|o| o.load(Ordering::Acquire))
            .sum::<usize>()
    };
    let eng = Engine::start(EngineConfig {
        pause_after: Duration::from_millis(300),
        sleep_after: Duration::from_millis(100),
        dht: false,
        listen: None,
        ..EngineConfig::default()
    })
    .await;
    let torrent = eng
        .add(
            fx.meta(),
            AddOptions {
                peers,
                ..AddOptions::default()
            },
        )
        .unwrap();
    let mut reader = torrent.open(FileIdx(0), 0).unwrap();
    let mut got = reader.next().await.unwrap().unwrap().to_vec();
    tokio::time::timeout(Duration::from_secs(2), async {
        while torrent.status().peers < 16 || silent_open() < 4 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("all peers connect");
    // The silent peers join (empty) only after the 3 s join wait; the reader
    // pauses well before that.
    tokio::time::timeout(Duration::from_secs(2), async {
        while torrent.counters().readers_paused.load(Ordering::Relaxed) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("reader pauses");
    tokio::time::timeout(Duration::from_secs(1), async {
        while silent_open() > 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the unjoined connections go first");
    tokio::time::timeout(Duration::from_secs(1), async {
        while torrent.status().peers > 8 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("a paused torrent keeps at most 8 peers");
    assert_eq!(torrent.status().peers, 8, "8 measured seeders stay warm");
    got.extend_from_slice(&read_all(reader).await);
    assert_eq!(got, *fx.data);
    eng.shutdown().await;
}

/// `keep_warm` 0 turns the warm phase off: a paused torrent keeps all its peers
/// through `sleep_after`, then sleeps, as before keep-warm.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_keep_warm_zero_sleeps_after_the_grace_period() {
    use std::sync::atomic::Ordering;
    let fx = Fixture::new(256 * 1024, &[4 * 1024 * 1024], 78);
    let mut peers = Vec::new();
    for _ in 0..12 {
        peers.push(seeder(&fx, Faults::default()).await);
    }
    let eng = Engine::start(EngineConfig {
        pause_after: Duration::from_millis(300),
        sleep_after: Duration::from_millis(1500),
        keep_warm: Duration::ZERO,
        dht: false,
        listen: None,
        ..EngineConfig::default()
    })
    .await;
    let torrent = eng
        .add(
            fx.meta(),
            AddOptions {
                peers,
                ..AddOptions::default()
            },
        )
        .unwrap();
    let mut reader = torrent.open(FileIdx(0), 0).unwrap();
    let mut got = reader.next().await.unwrap().unwrap().to_vec();
    tokio::time::timeout(Duration::from_secs(5), async {
        while torrent.status().peers < 12 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("all peers connect");
    tokio::time::timeout(Duration::from_secs(3), async {
        while torrent.counters().readers_paused.load(Ordering::Relaxed) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("reader pauses");
    tokio::time::sleep(Duration::from_millis(500)).await;
    let status = torrent.status();
    assert!(!status.asleep);
    assert_eq!(status.peers, 12, "no warm trim");
    tokio::time::timeout(Duration::from_secs(3), async {
        while !torrent.status().asleep {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("sleeps after sleep_after");
    got.extend_from_slice(&read_all(reader).await);
    assert_eq!(got, *fx.data);
    eng.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_sleep_wake_race_1000() {
    use seedpipe_discovery::{PeerSource, SourceCtx};
    use seedpipe_engine::Id20;
    use std::{
        net::SocketAddr,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    struct CountedPeer {
        address: SocketAddr,
        discoveries: AtomicUsize,
    }
    impl PeerSource for CountedPeer {
        fn start(&self, _: Id20, _: SourceCtx) -> futures::stream::BoxStream<'static, SocketAddr> {
            self.discoveries.fetch_add(1, Ordering::Relaxed);
            futures::stream::iter([self.address]).boxed()
        }
        /// Loopback test seeders.
        fn local(&self) -> bool {
            true
        }
    }

    let fx = Fixture::new(256 * 1024, &[1024 * 1024], 75);
    let source = Arc::new(CountedPeer {
        address: seeder(&fx, Faults::default()).await,
        discoveries: AtomicUsize::new(0),
    });
    let eng = Engine::start(EngineConfig {
        dht: false,
        listen: None,
        sleep_after: Duration::from_millis(150),
        ..EngineConfig::default()
    })
    .await;
    let torrent = eng
        .add(
            fx.meta(),
            AddOptions {
                sources: vec![source.clone()],
                ..AddOptions::default()
            },
        )
        .unwrap();
    assert_eq!(
        read_all(torrent.open(FileIdx(0), 0).unwrap()).await,
        *fx.data
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while !torrent.status().asleep {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(source.discoveries.load(Ordering::Relaxed), 1);

    // Hold one request open so the other short-lived handles all share this wake.
    let mut reader = torrent.open_range(FileIdx(0), 0, 64 * 1024).unwrap();
    let mut racers = tokio::task::JoinSet::new();
    for _ in 0..10 {
        let torrent = torrent.clone();
        racers.spawn(async move {
            for _ in 0..100 {
                drop(torrent.open_range(FileIdx(0), 0, 0).unwrap());
                tokio::task::yield_now().await;
            }
        });
    }
    while let Some(result) = racers.join_next().await {
        result.unwrap();
    }
    let frame = tokio::time::timeout(Duration::from_secs(2), reader.next())
        .await
        .unwrap();
    assert_eq!(frame.unwrap().unwrap().as_ref(), &fx.data[..64 * 1024]);
    assert_eq!(source.discoveries.load(Ordering::Relaxed), 2);

    let (removed, racing_reader) = tokio::join!(eng.remove(&fx.info_hash), async {
        torrent.open_range(FileIdx(0), 0, 1024)
    });
    removed.unwrap();
    if let Ok(mut reader) = racing_reader {
        assert!(matches!(
            reader.next().await,
            Some(Err(seedpipe_engine::ReadError::Removed))
        ));
    }
    assert!(eng.get(&fx.info_hash).is_none());
    assert!(torrent.open(FileIdx(0), 0).is_err());
    assert_eq!(source.discoveries.load(Ordering::Relaxed), 2);
    eng.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn network_change_restarts_discovery_for_an_open_reader() {
    use seedpipe_discovery::{PeerSource, SourceCtx};
    use seedpipe_engine::Id20;
    use std::{
        net::SocketAddr,
        sync::{Arc, Mutex, atomic::Ordering},
    };

    struct RouteSource(Mutex<SocketAddr>);
    impl PeerSource for RouteSource {
        fn start(&self, _: Id20, _: SourceCtx) -> futures::stream::BoxStream<'static, SocketAddr> {
            futures::stream::iter([*self.0.lock().unwrap()]).boxed()
        }
        /// Loopback test seeders.
        fn local(&self) -> bool {
            true
        }
    }

    let fx = Fixture::new(256 * 1024, &[1024 * 1024], 74);
    let (old, requested) = stalling_seeder(&fx).await;
    let new = seeder(&fx, Faults::default()).await;
    let source = Arc::new(RouteSource(Mutex::new(old)));
    let eng = Engine::start(EngineConfig {
        dht: false,
        listen: None,
        ..EngineConfig::default()
    })
    .await;
    let torrent = eng
        .add(
            fx.meta(),
            AddOptions {
                sources: vec![source.clone()],
                ..AddOptions::default()
            },
        )
        .unwrap();
    let reader = torrent.open(FileIdx(0), 0).unwrap();
    let complete = tokio::spawn(read_all(reader));
    tokio::time::timeout(Duration::from_secs(2), async {
        while !requested.load(Ordering::Acquire) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("original peer should have received a request");
    *source.0.lock().unwrap() = new;
    eng.notify_network_changed();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), complete)
            .await
            .expect("stream should recover before the watchdog reannounces")
            .unwrap(),
        *fx.data
    );
    eng.shutdown().await;
}

/// The only seeder hangs up every 20 blocks; the engine redials it (with backoff)
/// until the file is complete.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_redials_a_dropping_peer() {
    let fx = Fixture::new(64 * 1024, &[1024 * 1024], 8);
    let peers = vec![
        seeder(
            &fx,
            Faults {
                drop_after: Some(20),
                ..Faults::default()
            },
        )
        .await,
    ];
    let eng = engine(16 << 20).await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers,
                ..AddOptions::default()
            },
        )
        .unwrap();
    let got = tokio::time::timeout(
        Duration::from_secs(60),
        read_all(t.open(FileIdx(0), 0).unwrap()),
    )
    .await
    .expect("never completed: the peer was not redialed");
    assert!(got == *fx.data, "bytes differ");
    eng.shutdown().await;
}

/// CORE-5: at the peer target, a peer that keeps choking us is replaced by a
/// fresh one found later (and the stream completes from it), with no stall
/// escalation needed to make room.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_replaces_choking_peers_at_the_target() {
    use seedpipe_discovery::{PeerSource, SourceCtx};
    use seedpipe_engine::Id20;
    use std::net::SocketAddr;

    /// Offers one address a little after discovery starts.
    struct Late(SocketAddr);
    impl PeerSource for Late {
        fn start(&self, _: Id20, _: SourceCtx) -> futures::stream::BoxStream<'static, SocketAddr> {
            let addr = self.0;
            futures::stream::once(async move {
                tokio::time::sleep(Duration::from_millis(300)).await;
                addr
            })
            .boxed()
        }
        fn local(&self) -> bool {
            true
        }
    }

    let fx = Fixture::new(64 * 1024, &[1024 * 1024], 9);
    let choker = Faults {
        never_unchoke: true,
        ..Faults::default()
    };
    let chokers = vec![seeder(&fx, choker).await, seeder(&fx, choker).await];
    let good = seeder(&fx, Faults::default()).await;
    let mut cfg = EngineConfig {
        peer_target: 2,
        dht: false,
        listen: None,
        ..EngineConfig::default()
    };
    cfg.sched.replace_after = 500_000;
    // No discovery poke (nor anything else the ladder does past 1 s) in this test.
    cfg.sched.stall_ladder = [1_000_000, 60_000_000, 90_000_000, 120_000_000];
    let eng = Engine::start(cfg).await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers: chokers,
                sources: vec![std::sync::Arc::new(Late(good))],
                ..AddOptions::default()
            },
        )
        .unwrap();
    let got = tokio::time::timeout(
        Duration::from_secs(15),
        read_all(t.open(FileIdx(0), 0).unwrap()),
    )
    .await
    .expect("the choking peers were never replaced");
    assert!(got == *fx.data, "bytes differ");
    tokio::time::timeout(Duration::from_secs(3), async {
        while t.status().peers > 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("back at the target");
    eng.shutdown().await;
}

/// At the peer target, slow seeders are swapped for a fast one found later
/// (turnover toward fast seeders): a stream reading flat out from three
/// 192 KiB/s seeders and a 32 KiB/s one makes the slowest replaceable, the connector dials the
/// fast seeder past the target, and the slow peer it replaces is dropped as
/// slow. The stream then completes far sooner than the slow peers could serve
/// it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_replaces_slow_peers_with_a_fast_seeder_at_the_target() {
    use seedpipe_discovery::{PeerSource, SourceCtx};
    use seedpipe_engine::Id20;
    use seedpipe_types::ticks;
    use std::net::SocketAddr;

    /// Offers one address a little after discovery starts.
    struct Late(SocketAddr);
    impl PeerSource for Late {
        fn start(&self, _: Id20, _: SourceCtx) -> futures::stream::BoxStream<'static, SocketAddr> {
            let addr = self.0;
            futures::stream::once(async move {
                tokio::time::sleep(Duration::from_millis(300)).await;
                addr
            })
            .boxed()
        }
        fn local(&self) -> bool {
            true
        }
    }

    // 16 MiB: about 27 s from the four slow seeders alone. The slowest is
    // well under half the others' rate (a swarm where everyone is as slow is
    // never churned: our link would be the limit).
    let fx = Fixture::new(64 * 1024, &[16 * 1024 * 1024], 11);
    let mut slows = Vec::new();
    for kib in [192, 192, 192, 32] {
        let slow = Faults {
            rate_bps: Some(kib * 1024),
            ..Faults::default()
        };
        slows.push(seeder(&fx, slow).await);
    }
    let fast = seeder(&fx, Faults::default()).await;
    let mut cfg = EngineConfig {
        peer_target: 4,
        replace_dials: 2,
        dht: false,
        listen: None,
        ..EngineConfig::default()
    };
    cfg.sched.turnover_probation = ticks::secs(2);
    cfg.sched.turnover_sat_min = ticks::secs(1);
    cfg.sched.turnover_every = ticks::secs(1);
    cfg.sched.turnover_min_peers = 2;
    cfg.sched.turnover_slow_floor = 256 * 1024;
    // No discovery poke or burst past the target in this test: only turnover
    // makes room.
    cfg.sched.stall_ladder = [1_000_000, 60_000_000, 90_000_000, 120_000_000];
    let eng = Engine::start(cfg).await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers: slows,
                sources: vec![std::sync::Arc::new(Late(fast))],
                ..AddOptions::default()
            },
        )
        .unwrap();
    let started = Instant::now();
    let got = tokio::time::timeout(
        Duration::from_secs(20),
        read_all(t.open(FileIdx(0), 0).unwrap()),
    )
    .await
    .expect("the slow peers were never replaced by the fast seeder");
    assert!(got == *fx.data, "bytes differ");
    let telemetry = t.telemetry().await.unwrap();
    assert!(
        telemetry.dropped_slow >= 1,
        "no peer was dropped as slow ({:?} to read)",
        started.elapsed()
    );
    eng.shutdown().await;
}

/// A reader starving past the discovery poke raises the peer cap for a while:
/// a peer found while the torrent sat at its target (with nobody replaceable)
/// is dialled and serves the stream.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_dials_past_the_target_while_a_reader_starves() {
    use seedpipe_discovery::{PeerSource, SourceCtx};
    use seedpipe_engine::Id20;
    use std::net::SocketAddr;

    struct Late(SocketAddr);
    impl PeerSource for Late {
        fn start(&self, _: Id20, _: SourceCtx) -> futures::stream::BoxStream<'static, SocketAddr> {
            let addr = self.0;
            futures::stream::once(async move {
                tokio::time::sleep(Duration::from_millis(300)).await;
                addr
            })
            .boxed()
        }
        fn local(&self) -> bool {
            true
        }
    }

    let fx = Fixture::new(64 * 1024, &[1024 * 1024], 10);
    let choker = Faults {
        never_unchoke: true,
        ..Faults::default()
    };
    let chokers = vec![seeder(&fx, choker).await, seeder(&fx, choker).await];
    let (good, payload) = support::paused_seeder(&fx).await;
    let mut cfg = EngineConfig {
        peer_target: 2,
        dht: false,
        listen: None,
        ..EngineConfig::default()
    };
    // Nobody is replaceable: only the burst can make room.
    cfg.sched.replace_after = 3_600_000_000;
    let eng = Engine::start(cfg).await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers: chokers,
                sources: vec![std::sync::Arc::new(Late(good))],
                ..AddOptions::default()
            },
        )
        .unwrap();
    let began = Instant::now();
    // Reading the last block can trim a choker before a watcher runs.
    // Keep the reader starving until we have observed the extra peer.
    let reader = t.open(FileIdx(0), 0).unwrap();
    let got = tokio::time::timeout(Duration::from_secs(15), async {
        let observe = async {
            while t.status().peers < 3 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(t.status().peers, 3, "one past the target during the burst");
            assert!(
                began.elapsed() >= Duration::from_secs(2),
                "dialled only after the poke"
            );
            payload.send_replace(true);
        };
        let (bytes, ()) = tokio::join!(read_all(reader), observe);
        bytes
    })
    .await
    .expect("no burst: the stream starved");
    assert!(got == *fx.data, "bytes differ");
    eng.shutdown().await;
}

/// CORE-8: the request queue size a peer advertises in its BEP 10 handshake
/// caps the requests we keep outstanding to it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_honours_the_peers_reqq() {
    let fx = Fixture::new(64 * 1024, &[1024 * 1024], 11);
    let (peer, most) = support::queue_seeder(&fx, 2).await;
    let eng = engine(16 << 20).await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers: vec![peer],
                ..AddOptions::default()
            },
        )
        .unwrap();
    let got = read_all(t.open(FileIdx(0), 0).unwrap()).await;
    assert!(got == *fx.data, "bytes differ");
    let most = most.load(std::sync::atomic::Ordering::Acquire);
    assert!((1..=2).contains(&most), "{most} requests queued at once");
    eng.shutdown().await;
}

/// CORE-4: interested peers get 4 regular upload slots plus 1 optimistic one,
/// never more.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_unchokes_four_regular_and_one_optimistic_peer() {
    use std::sync::atomic::Ordering;
    let fx = Fixture::new(64 * 1024, &[1024 * 1024], 12);
    let mut peers = vec![seeder(&fx, Faults::default()).await];
    let mut flags = Vec::new();
    for _ in 0..6 {
        let (addr, flag) = support::leecher(&fx).await;
        peers.push(addr);
        flags.push(flag);
    }
    let eng = engine(16 << 20).await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers,
                ..AddOptions::default()
            },
        )
        .unwrap();
    let mut reader = t.open(FileIdx(0), 0).unwrap();
    let _ = reader.next().await;
    let unchoked = || flags.iter().filter(|f| f.load(Ordering::Acquire)).count();
    tokio::time::timeout(Duration::from_secs(5), async {
        while unchoked() < 5 {
            assert!(unchoked() <= 5);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("4 regular slots and the optimistic one fill");
    for _ in 0..50 {
        assert_eq!(unchoked(), 5, "one interested peer waits its turn");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    drop(reader);
    eng.shutdown().await;
}

/// CORE-4: the periodic rechoke gives a regular upload slot to the interested
/// peer that sent us the most, ahead of peers that came first and sent nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_rechokes_in_favour_of_peers_that_upload_to_us() {
    use seedpipe_discovery::{PeerSource, SourceCtx};
    use seedpipe_engine::Id20;
    use std::net::SocketAddr;
    use std::sync::atomic::Ordering;

    struct Late(SocketAddr);
    impl PeerSource for Late {
        fn start(&self, _: Id20, _: SourceCtx) -> futures::stream::BoxStream<'static, SocketAddr> {
            let addr = self.0;
            futures::stream::once(async move {
                tokio::time::sleep(Duration::from_millis(500)).await;
                addr
            })
            .boxed()
        }
        fn local(&self) -> bool {
            true
        }
    }

    let fx = Fixture::new(64 * 1024, &[4 * 1024 * 1024], 13);
    let mut peers = Vec::new();
    let mut leechers = Vec::new();
    for _ in 0..6 {
        let (addr, flag) = support::leecher(&fx).await;
        peers.push(addr);
        leechers.push(flag);
    }
    let (trader, traded) = support::trader(&fx).await;
    let eng = engine(16 << 20).await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers,
                sources: vec![std::sync::Arc::new(Late(trader))],
                ..AddOptions::default()
            },
        )
        .unwrap();
    let unchoked = || {
        leechers
            .iter()
            .filter(|f| f.load(Ordering::Acquire))
            .count()
    };
    tokio::time::timeout(Duration::from_secs(3), async {
        while unchoked() < 5 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the leechers take every slot first");
    // The trader is the only source of the file. An open reader keeps the
    // torrent awake until the next rechoke.
    let hold = t.open(FileIdx(0), 0).unwrap();
    let got = read_all(t.open(FileIdx(0), 0).unwrap()).await;
    assert!(got == *fx.data);
    assert!(!traded.load(Ordering::Acquire), "no free slot yet");
    tokio::time::timeout(Duration::from_secs(12), async {
        while !traded.load(Ordering::Acquire) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the next rechoke unchokes the peer that uploaded to us");
    assert!(unchoked() <= 4, "it took a leecher's slot");
    drop(hold);
    eng.shutdown().await;
}

/// Two parallel flat-out streams get about the throughput of one (the bench's
/// parallel scenario), and each gets a fair share.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_parallel_streams_share() {
    let fx = Fixture::new(256 * 1024, &[256 * 1024 * 1024], 9);
    let mut peers = Vec::new();
    for _ in 0..4 {
        peers.push(seeder(&fx, Faults::default()).await);
    }
    let eng = engine(64 << 20).await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers,
                ..AddOptions::default()
            },
        )
        .unwrap();
    let mb = 1024 * 1024u64;
    let one = Instant::now();
    let got = read_all(t.open_range(FileIdx(0), 0, 48 * mb).unwrap()).await;
    let single = one.elapsed();
    assert_eq!(got.len() as u64, 48 * mb);
    let two = Instant::now();
    let a = tokio::spawn(read_all(
        t.open_range(FileIdx(0), 50 * mb, 98 * mb).unwrap(),
    ));
    let b = tokio::spawn(read_all(
        t.open_range(FileIdx(0), 120 * mb, 168 * mb).unwrap(),
    ));
    let (a, b) = (a.await.unwrap(), b.await.unwrap());
    let both = two.elapsed();
    assert!(a == fx.data[50 * mb as usize..98 * mb as usize]);
    assert!(b == fx.data[120 * mb as usize..168 * mb as usize]);
    println!("one stream 48 MiB in {single:?}; two streams 2x48 MiB in {both:?}");
    // Twice the bytes should not take much more than twice as long. The
    // single read takes about 0.1 s, so a second of slack absorbs scheduler
    // noise on two-core runners; starving shows as seconds (and read_all
    // fails any frame that takes 15 s).
    assert!(
        both < single * 4 + Duration::from_secs(1),
        "parallel streams starve: {both:?} vs {single:?}"
    );
    eng.shutdown().await;
}

/// A peer that sends half a block and stalls must not hold that block hostage: a
/// copy from another peer completes it (the claim is taken when a payload is
/// complete, not at its header), long before the stalled frame's 30 s timeout.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_stalled_frame_does_not_block_the_piece() {
    let fx = Fixture::new(64 * 1024, &[4 * 1024 * 1024], 10);
    let (stall, hit) = stalling_seeder(&fx).await;
    let good = seeder(&fx, Faults::default()).await;
    let eng = engine(16 << 20).await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers: vec![stall, good],
                ..AddOptions::default()
            },
        )
        .unwrap();
    let start = Instant::now();
    let got = tokio::time::timeout(
        Duration::from_secs(25),
        read_all(t.open(FileIdx(0), 0).unwrap()),
    )
    .await
    .expect("the stalled frame held its block");
    assert!(got == *fx.data, "bytes differ");
    assert!(
        hit.load(std::sync::atomic::Ordering::Acquire),
        "the stalling peer never got a request (test did not exercise the stall)"
    );
    println!("read past a stalled frame in {:?}", start.elapsed());
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "took {:?}",
        start.elapsed()
    );
    eng.shutdown().await;
}

/// Dials are counted by where their address came from: a peer a DHT-like
/// source named shows under "dht", not under the manual peers' "other".
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dials_are_counted_by_the_source_that_named_the_peer() {
    use seedpipe_discovery::{Origin, PeerSource, SourceCtx};
    use seedpipe_engine::Id20;
    use std::net::SocketAddr;

    struct Dht(SocketAddr);
    impl PeerSource for Dht {
        fn start(&self, _: Id20, _: SourceCtx) -> futures::stream::BoxStream<'static, SocketAddr> {
            futures::stream::iter([self.0]).boxed()
        }
        fn local(&self) -> bool {
            true
        }
        fn origin(&self) -> Origin {
            Origin::Dht
        }
    }

    let fx = Fixture::new(64 * 1024, &[256 * 1024], 21);
    let good = seeder(&fx, Faults::default()).await;
    let eng = Engine::start(EngineConfig {
        dht: false,
        listen: None,
        ..EngineConfig::default()
    })
    .await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers: Vec::new(),
                sources: vec![std::sync::Arc::new(Dht(good))],
                ..AddOptions::default()
            },
        )
        .unwrap();
    let got = tokio::time::timeout(
        Duration::from_secs(15),
        read_all(t.open(FileIdx(0), 0).unwrap()),
    )
    .await
    .expect("never completed");
    assert!(got == *fx.data, "bytes differ");
    // The peer can deliver the whole file before the actor processes the
    // dial completion. Wait for accounting, then check the actual origin.
    let by_origin = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let origins: Vec<_> = t.counters().dial_origins().collect();
            if !origins.is_empty() {
                return origins;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("file completed but no dial was accounted for");
    assert_eq!(by_origin.len(), 1, "{by_origin:?}");
    assert_eq!(by_origin[0].0, "dht");
    assert!(by_origin[0].1[0] >= 1, "the dial connected: {by_origin:?}");
    eng.shutdown().await;
}
