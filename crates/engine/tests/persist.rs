//! Persistence through the engine (DESIGN §11.1): torrents saved on add, restored
//! lazily, loaded on first use, forgotten on remove, retried after a failed write.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::{net::SocketAddr, sync::Arc, time::Duration};

use futures::StreamExt;
use seedpipe_engine::{
    Engine, EngineConfig, EngineError, Entry, FileReader, Id20, Link, MemStore, MetaStore,
    Restored, StoreError, TorrentRecord,
};
use seedpipe_types::FileIdx;
use support::{Faults, Fixture, seeder};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn cfg() -> EngineConfig {
    EngineConfig {
        cache_bytes: 64 << 20,
        hash_threads: Some(2),
        dht: false,
        upnp: false,
        metadata_timeout: Duration::from_secs(2),
        ..EngineConfig::default()
    }
}

/// An HTTP tracker that announces `peers` to everyone.
async fn tracker(peers: Vec<SocketAddr>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut compact = Vec::new();
    for p in &peers {
        let SocketAddr::V4(v4) = p else { continue };
        compact.extend_from_slice(&v4.ip().octets());
        compact.extend_from_slice(&v4.port().to_be_bytes());
    }
    let mut body = format!("d8:intervali30e5:peers{}:", compact.len()).into_bytes();
    body.extend_from_slice(&compact);
    body.push(b'e');
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            let body = body.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf).await;
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(&body).await;
            });
        }
    });
    format!("http://{addr}/announce")
}

/// `.torrent` bytes for the fixture, announcing to `tracker`.
fn torrent_file(fx: &Fixture, tracker: &str) -> Vec<u8> {
    let mut t = format!("d8:announce{}:{tracker}4:info", tracker.len()).into_bytes();
    t.extend_from_slice(&fx.meta_info);
    t.push(b'e');
    t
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

async fn swarm(fx: &Fixture) -> Vec<u8> {
    let peers = vec![
        seeder(fx, Faults::default()).await,
        seeder(fx, Faults::default()).await,
    ];
    torrent_file(fx, &tracker(peers).await)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_restores_lazily_and_streams_after_restart() {
    let fx = Fixture::new(256 * 1024, &[3 * 1024 * 1024 + 777, 1024 * 1024], 11);
    let link = Link::Torrent(swarm(&fx).await);
    let store = Arc::new(MemStore::default());

    let first = Engine::start_with_store(cfg(), store.clone()).await;
    let (t, created) = first
        .add_link_with_outcome(&link, Default::default())
        .await
        .unwrap();
    assert!(created);
    assert_eq!(first.persisted(&t.info_hash()), Some(true));
    first.shutdown().await;

    let second = Engine::start_with_store(cfg(), store.clone()).await;
    assert_eq!(second.restore().await.unwrap(), 1);
    // Restored lazily: listed, not loaded.
    assert!(second.get(&fx.info_hash).is_none());
    let entries = second.entries();
    assert_eq!(entries.len(), 1);
    let Entry::Stored(rec) = &entries[0] else {
        panic!("restored torrent should not be loaded yet")
    };
    assert_eq!(rec.files.len(), 2);
    assert_eq!(rec.name, "fixture");
    assert!(!entries[0].status().streams.iter().any(|_| true));

    // First use loads it from the store and finds peers via the stored tracker.
    let t = second.torrent(&fx.info_hash).await.unwrap();
    assert!(second.entry(&fx.info_hash).unwrap().is_loaded());
    let got = read_all(t.open(FileIdx(0), 0).unwrap()).await;
    assert!(
        got == fx.data[..fx.files[0] as usize],
        "bytes differ after restore"
    );
    // Adding the same torrent again returns it, not a duplicate.
    let (_, created) = second
        .add_link_with_outcome(&link, Default::default())
        .await
        .unwrap();
    assert!(!created);
    assert_eq!(store.load_all().unwrap().torrents.len(), 1);
    second.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_removes_a_stored_torrent_without_loading_it() {
    let fx = Fixture::new(256 * 1024, &[1024 * 1024], 12);
    let link = Link::Torrent(swarm(&fx).await);
    let store = Arc::new(MemStore::default());
    let first = Engine::start_with_store(cfg(), store.clone()).await;
    first
        .add_link_with_outcome(&link, Default::default())
        .await
        .unwrap();
    first.shutdown().await;

    let second = Engine::start_with_store(cfg(), store.clone()).await;
    second.restore().await.unwrap();
    second.remove(&fx.info_hash).await.unwrap();
    assert!(second.entry(&fx.info_hash).is_none());
    assert!(store.load_all().unwrap().torrents.is_empty());
    assert!(store.load_info(&fx.info_hash).unwrap().is_none());
    assert!(matches!(
        second.remove(&fx.info_hash).await,
        Err(EngineError::NotFound)
    ));
    assert!(matches!(
        second.torrent(&fx.info_hash).await,
        Err(EngineError::NotFound)
    ));
    second.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_retries_a_failed_save_and_leaves_failed_remove_visible() {
    let fx = Fixture::new(256 * 1024, &[1024 * 1024], 13);
    let link = Link::Torrent(swarm(&fx).await);
    let store = Arc::new(MemStore::default());
    let eng = Engine::start_with_store(cfg(), store.clone()).await;

    store.fail_writes(true);
    let (t, _) = eng
        .add_link_with_outcome(&link, Default::default())
        .await
        .unwrap();
    // Accepted in memory, reported as not persisted.
    assert_eq!(eng.persisted(&t.info_hash()), Some(false));
    store.fail_writes(false);
    eng.shutdown().await; // the final pass retries
    assert_eq!(store.load_all().unwrap().torrents.len(), 1);

    // A failed delete must remain visible and can be retried by the caller.
    let eng = Engine::start_with_store(cfg(), store.clone()).await;
    eng.restore().await.unwrap();
    store.fail_writes(true);
    assert!(matches!(
        eng.remove(&fx.info_hash).await,
        Err(EngineError::Store(_))
    ));
    assert!(eng.entry(&fx.info_hash).is_some());
    store.fail_writes(false);
    eng.remove(&fx.info_hash).await.unwrap();
    eng.shutdown().await;
    assert!(store.load_all().unwrap().torrents.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_refetches_and_repairs_unusable_stored_metadata() {
    let fx = Fixture::new(256 * 1024, &[1024 * 1024], 14);
    let link = Link::Torrent(swarm(&fx).await);
    let store = Arc::new(MemStore::default());
    let first = Engine::start_with_store(cfg(), store.clone()).await;
    first
        .add_link_with_outcome(&link, Default::default())
        .await
        .unwrap();
    first.shutdown().await;
    // Corrupt the stored info dictionary (it no longer matches the info hash).
    let rec = store.load_all().unwrap().torrents.remove(0);
    store.save_meta(&rec, b"d4:name3:bade").unwrap();

    let second = Engine::start_with_store(cfg(), store.clone()).await;
    second.restore().await.unwrap();
    // The corrupt copy is not used: the metadata comes from peers (via the stored
    // tracker), the torrent streams, and the store is repaired.
    let t = tokio::time::timeout(Duration::from_secs(10), second.torrent(&fx.info_hash))
        .await
        .expect("loading must finish within the metadata timeout")
        .unwrap();
    let got = read_all(t.open(FileIdx(0), 0).unwrap()).await;
    assert!(got == *fx.data, "bytes differ");
    assert_eq!(
        store.load_info(&fx.info_hash).unwrap().as_deref(),
        Some(&fx.meta_info[..]),
        "stored metadata repaired"
    );
    second.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_gives_up_cleanly_when_metadata_is_unavailable() {
    let fx = Fixture::new(256 * 1024, &[1024 * 1024], 16);
    // A tracker with no peers: nobody can supply the metadata.
    let link_bytes = torrent_file(&fx, &tracker(Vec::new()).await);
    let store = Arc::new(MemStore::default());
    let rec = {
        let eng = Engine::start_with_store(cfg(), store.clone()).await;
        eng.add_link_with_outcome(&Link::Torrent(link_bytes), Default::default())
            .await
            .unwrap();
        eng.shutdown().await;
        store.load_all().unwrap().torrents.remove(0)
    };
    store.save_meta(&rec, b"garbage").unwrap();
    let eng = Engine::start_with_store(cfg(), store.clone()).await;
    eng.restore().await.unwrap();
    let r = tokio::time::timeout(Duration::from_secs(10), eng.torrent(&fx.info_hash))
        .await
        .expect("loading must give up within the metadata timeout");
    assert!(r.is_err(), "corrupt metadata must not be used");
    assert!(
        eng.entry(&fx.info_hash).is_some(),
        "the record stays for a later try"
    );
    eng.shutdown().await;
}

#[tokio::test]
async fn it_records_where_a_long_stream_was() {
    let fx = Fixture::new(256 * 1024, &[12 * 1024 * 1024], 15);
    let link = Link::Torrent(swarm(&fx).await);
    let store = Arc::new(MemStore::default());
    let eng = Engine::start_with_store(cfg(), store.clone()).await;
    let (t, _) = eng
        .add_link_with_outcome(&link, Default::default())
        .await
        .unwrap();
    // A short probe of the tail must not count.
    let tail = fx.files[0] - 64 * 1024;
    drop(read_all(t.open(FileIdx(0), tail).unwrap()).await);
    // A long stream: read 6 MiB, then keep it open past the minimum age.
    let mut r = t.open(FileIdx(0), 1024 * 1024).unwrap();
    let mut read = 0u64;
    while read < 6 * 1024 * 1024 {
        read += r.next().await.unwrap().unwrap().len() as u64;
    }
    // The minimum stream age passes on the paused clock.
    tokio::time::pause();
    tokio::time::sleep(Duration::from_secs(11)).await;
    eng.shutdown().await;
    drop(r);
    let rec = store.load_all().unwrap().torrents.remove(0);
    let resume = rec.resume_of(0).expect("a resume position");
    assert!(
        resume.offset >= 7 * 1024 * 1024 && resume.offset < tail,
        "resume at {} should follow the long stream, not the tail probe",
        resume.offset
    );
}

#[tokio::test]
async fn conversion_reads_do_not_replace_the_browser_resume_position() {
    let len = 12 * 1024 * 1024;
    let fx = Fixture::new(256 * 1024, &[len], 23);
    let link = Link::Torrent(swarm(&fx).await);
    let store = Arc::new(MemStore::default());
    let eng = Engine::start_with_store(cfg(), store.clone()).await;
    let (torrent, _) = eng
        .add_link_with_outcome(&link, Default::default())
        .await
        .unwrap();
    eng.set_resume_time(fx.info_hash, 0, 150_000, Some(600_000))
        .await
        .unwrap();

    let mut conversion = torrent.open_conversion_range(FileIdx(0), 0, len).unwrap();
    let mut bytes = 0;
    while bytes < 6 * 1024 * 1024 {
        bytes += conversion.next().await.unwrap().unwrap().len();
    }
    tokio::time::pause();
    tokio::time::sleep(Duration::from_secs(11)).await;
    assert_eq!(torrent.stream_statuses().len(), 1);
    eng.shutdown().await;
    drop(conversion);

    let record = store.load_all().unwrap().torrents.remove(0);
    let resume = record.resume_of(0).expect("browser resume position");
    assert_eq!(resume.position_ms, Some(150_000));
    assert_eq!(resume.offset, 0);
}

/// A player that reports nothing (VLC) leaves only a byte offset: the duration
/// read once from the file's Matroska header, already in memory, turns it into
/// an estimated time, and is kept with the mark.
#[tokio::test]
async fn a_container_duration_turns_the_offset_into_a_time() {
    let len = 12 * 1024 * 1024;
    let data = support::matroska(len, 600_000.0, 17);
    let fx = Fixture::with_data(256 * 1024, &[("movie.mkv".into(), len as u64)], data);
    let link = Link::Torrent(swarm(&fx).await);
    let store = Arc::new(MemStore::default());
    let eng = Engine::start_with_store(cfg(), store.clone()).await;
    let (t, _) = eng
        .add_link_with_outcome(&link, Default::default())
        .await
        .unwrap();
    let mut r = t.open(FileIdx(0), 0).unwrap();
    let mut read = 0u64;
    while read < 6 * 1024 * 1024 {
        read += r.next().await.unwrap().unwrap().len() as u64;
    }
    // The minimum stream age passes on the paused clock.
    tokio::time::pause();
    tokio::time::sleep(Duration::from_secs(13)).await;
    let mark = eng
        .record(&fx.info_hash)
        .unwrap()
        .resume_of(0)
        .expect("a mark");
    assert_eq!(mark.container_duration_ms, Some(600_000));
    assert_eq!((mark.position_ms, mark.duration_ms), (None, None));
    let at = mark.time_ms(len as u64).expect("an estimated time");
    assert_eq!(at, mark.offset * 600_000 / len as u64);
    assert!(at >= 300_000 && mark.time_is_estimated(len as u64), "{at}");
    eng.shutdown().await;
    drop(r);
    let rec = store.load_all().unwrap().torrents.remove(0);
    assert_eq!(
        rec.resume_of(0).unwrap().container_duration_ms,
        Some(600_000),
        "kept"
    );
}

#[tokio::test]
async fn a_finished_file_stays_finished_while_its_stream_drains() {
    let fx = Fixture::new(256 * 1024, &[12 * 1024 * 1024], 16);
    let link = Link::Torrent(swarm(&fx).await);
    let store = Arc::new(MemStore::default());
    let eng = Engine::start_with_store(cfg(), store.clone()).await;
    let (t, _) = eng
        .add_link_with_outcome(&link, Default::default())
        .await
        .unwrap();
    let mut r = t.open(FileIdx(0), 1024 * 1024).unwrap();
    let mut read = 0u64;
    while read < 6 * 1024 * 1024 {
        read += r.next().await.unwrap().unwrap().len() as u64;
    }
    // The minimum stream age passes on the paused clock.
    tokio::time::pause();
    tokio::time::sleep(Duration::from_secs(11)).await;
    // The player reports the end while its connection is still open.
    eng.set_resume_time(fx.info_hash, 0, 3_590_000, Some(3_600_000))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    // Shutdown samples once more; the draining stream must not count.
    eng.shutdown().await;
    drop(r);
    let rec = store.load_all().unwrap().torrents.remove(0);
    assert!(
        rec.resume_of(0).is_none(),
        "a finished file got a mark back"
    );
    assert!(rec.watched_at(0).is_some(), "a finished file is watched");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn edits_publish_after_durable_write_without_replacing_an_open_reader() {
    let fixture = Fixture::new(256 * 1024, &[1024 * 1024], 28);
    let store = Arc::new(MemStore::default());
    let engine = Engine::start_with_store(cfg(), store.clone()).await;
    let handle = engine
        .add_link(&Link::Torrent(swarm(&fixture).await), Default::default())
        .await
        .unwrap();
    let mut reader = handle.open(FileIdx(0), 0).unwrap();
    let first = tokio::time::timeout(Duration::from_secs(10), reader.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(first.len() < fixture.data.len());

    store.fail_writes(true);
    let failed = engine
        .edit_details(fixture.info_hash, |details| {
            details.title = Some("Rejected".into())
        })
        .await;
    assert!(matches!(failed, Err(EngineError::Store(_))));
    assert!(
        engine
            .entry(&fixture.info_hash)
            .unwrap()
            .details()
            .title
            .is_none()
    );
    store.fail_writes(false);
    let entry = engine
        .edit_details(fixture.info_hash, |details| {
            details.title = Some("Edited".into())
        })
        .await
        .unwrap();
    assert_eq!(entry.details().title.as_deref(), Some("Edited"));
    assert_eq!(
        store.load_all().unwrap().torrents[0]
            .details
            .title
            .as_deref(),
        Some("Edited")
    );

    let mut bytes = first.to_vec();
    bytes.extend(read_all(reader).await);
    assert_eq!(bytes, *fixture.data);
    engine.shutdown().await;
}

/// Posters saved with the Lampa account's email lose it when restored, in the
/// store too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restoring_drops_the_email_from_a_saved_poster() {
    let fx = Fixture::new(64 * 1024, &[1024 * 1024], 22);
    let store = Arc::new(MemStore::default());
    let first = Engine::start_with_store(cfg(), store.clone()).await;
    let link = Link::Torrent(torrent_file(&fx, "http://127.0.0.1:1/announce"));
    let details = seedpipe_engine::TorrentDetails {
        poster_url: Some("https://imagetmdb.com/t/p/w500/a.jpg?email=me%40example.test".into()),
        ..Default::default()
    };
    first
        .add_link_with_details(&link, Default::default(), details)
        .await
        .unwrap();
    first.shutdown().await;

    let clean = Some("https://imagetmdb.com/t/p/w500/a.jpg");
    let second = Engine::start_with_store(cfg(), store.clone()).await;
    assert_eq!(second.restore().await.unwrap(), 1);
    let shown = second.entry(&fx.info_hash).unwrap().details();
    assert_eq!(shown.poster_url.as_deref(), clean);
    second.shutdown().await;
    let saved = store.load_all().unwrap().torrents.remove(0);
    assert_eq!(saved.details.poster_url.as_deref(), clean);
}

async fn stored_engine(fx: &Fixture, store: Arc<dyn MetaStore>) -> Engine {
    let eng = Engine::start_with_store(cfg(), store).await;
    let link = Link::Torrent(torrent_file(fx, "http://127.0.0.1:1/announce"));
    eng.add_link_with_outcome(&link, Default::default())
        .await
        .unwrap();
    eng
}

fn stored_position(store: &dyn MetaStore) -> Option<u64> {
    let rec = store.load_all().unwrap().torrents.remove(0);
    rec.resume_of(0).and_then(|r| r.position_ms)
}

/// CDX-3: a retry of a resume write that failed must write, even though the
/// value in memory already matches: answering Ok without writing would claim a
/// durability the store never confirmed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_identical_retry_after_a_failed_resume_write_is_durable() {
    let fx = Fixture::new(64 * 1024, &[1024 * 1024], 21);
    let store = Arc::new(MemStore::default());
    let eng = stored_engine(&fx, store.clone()).await;
    store.fail_writes(true);
    assert!(matches!(
        eng.set_resume_time(fx.info_hash, 0, 100_000, None).await,
        Err(EngineError::Store(_))
    ));
    store.fail_writes(false);
    eng.set_resume_time(fx.info_hash, 0, 100_000, None)
        .await
        .unwrap();
    assert_eq!(stored_position(store.as_ref()), Some(100_000));
    assert_eq!(eng.pending_records(), 0);
    eng.shutdown().await;
}

/// A store whose next durable record write waits for a signal.
#[derive(Default)]
struct GatedStore {
    inner: MemStore,
    gate: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    entered: tokio::sync::Notify,
    /// Durable record writes finished.
    written: std::sync::atomic::AtomicUsize,
}

impl MetaStore for GatedStore {
    fn load_all(&self) -> Result<Restored, StoreError> {
        self.inner.load_all()
    }
    fn load_info(&self, ih: &Id20) -> Result<Option<Vec<u8>>, StoreError> {
        self.inner.load_info(ih)
    }
    fn save_meta(&self, r: &TorrentRecord, info: &[u8]) -> Result<(), StoreError> {
        self.inner.save_meta(r, info)
    }
    fn save_record(&self, r: &TorrentRecord) -> Result<(), StoreError> {
        self.inner.save_record(r)
    }
    fn save_record_durable(&self, r: &TorrentRecord) -> Result<(), StoreError> {
        let gate = self.gate.lock().unwrap().take();
        if let Some(gate) = gate {
            self.entered.notify_one();
            let _ = gate.recv();
        }
        let result = self.inner.save_record_durable(r);
        self.written
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        result
    }
    fn remove(&self, ih: &Id20) -> Result<(), StoreError> {
        self.inner.remove(ih)
    }
    fn get_values(&self, keys: &[&str]) -> Result<Vec<Option<Vec<u8>>>, StoreError> {
        self.inner.get_values(keys)
    }
    fn put_values(&self, values: &[(&str, &[u8])]) -> Result<(), StoreError> {
        self.inner.put_values(values)
    }
    fn flush(&self) -> Result<(), StoreError> {
        self.inner.flush()
    }
}

/// CDX-3: a caller that goes away while its resume write is in the store must
/// not let that older write land after a newer one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancelled_resume_write_does_not_overwrite_a_newer_one() {
    let fx = Fixture::new(64 * 1024, &[1024 * 1024], 22);
    let store = Arc::new(GatedStore::default());
    let eng = stored_engine(&fx, store.clone()).await;
    let (release, gate) = std::sync::mpsc::channel();
    *store.gate.lock().unwrap() = Some(gate);
    {
        // The client disconnects while the older write is in the store.
        let entered = store.entered.notified();
        let older = eng.set_resume_time(fx.info_hash, 0, 100_000, None);
        tokio::select! {
            r = older => panic!("the gated write finished: {r:?}"),
            () = entered => {}
        }
    }
    let newer = tokio::spawn({
        let eng = eng.clone();
        let ih = fx.info_hash;
        async move { eng.set_resume_time(ih, 0, 200_000, None).await }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    release.send(()).unwrap();
    newer.await.unwrap().unwrap();
    // Let the orphaned older write land, wherever it is ordered.
    tokio::time::timeout(Duration::from_secs(5), async {
        while store.written.load(std::sync::atomic::Ordering::SeqCst) < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(stored_position(store.as_ref()), Some(200_000));
    let kept = eng.record(&fx.info_hash).unwrap().resume_of(0).unwrap();
    assert_eq!(kept.position_ms, Some(200_000));
    eng.shutdown().await;
}

/// Wait up to `secs` for `done`.
async fn eventually(what: &str, secs: u64, mut done: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(secs), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}"));
}

/// CDX-6: a loaded torrent asleep with no stream for `idle_unload` goes back to
/// its stored record, which frees its actor, scheduler, piece table, peers and
/// metadata, and its next use loads it again. A paused player's open stream keeps
/// it loaded.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_idle_torrent_unloads_to_its_record_and_loads_again() {
    let fx = Fixture::new(64 * 1024, &[1024 * 1024 + 5], 31);
    let link = Link::Torrent(swarm(&fx).await);
    let eng = Engine::start_with_store(
        EngineConfig {
            pause_after: Duration::from_millis(200),
            sleep_after: Duration::from_millis(100),
            // A paused reader keeps the torrent warm this long before it sleeps.
            keep_warm: Duration::from_millis(100),
            idle_unload: Some(Duration::from_millis(100)),
            ..cfg()
        },
        Arc::new(MemStore::default()),
    )
    .await;
    let (t, _) = eng
        .add_link_with_outcome(&link, Default::default())
        .await
        .unwrap();
    let got = read_all(t.open(FileIdx(0), 0).unwrap()).await;
    assert!(got == fx.data[..], "bytes differ");

    // A stream left open by a paused player: asleep, but still in use.
    let mut paused = t.open(FileIdx(0), 0).unwrap();
    paused.next().await.unwrap().unwrap();
    eventually("the torrent never slept", 10, || t.status().asleep).await;
    tokio::time::sleep(Duration::from_millis(4500)).await;
    assert!(
        eng.get(&fx.info_hash).is_some(),
        "unloaded under an open stream"
    );
    drop(paused);

    let meta = Arc::downgrade(t.meta());
    let geometry = Arc::downgrade(&t.meta().geometry);
    drop(t);
    eventually("the idle torrent stayed loaded", 15, || {
        eng.get(&fx.info_hash).is_none()
    })
    .await;
    assert!(matches!(eng.entry(&fx.info_hash), Some(Entry::Stored(_))));
    // Whatever held the metadata or the piece geometry is gone: the actor and
    // its scheduler and piece table, the connector, the peer sessions.
    eventually("the torrent's memory was not freed", 10, || {
        meta.upgrade().is_none() && geometry.upgrade().is_none()
    })
    .await;

    let t = eng.torrent(&fx.info_hash).await.unwrap();
    let got = read_all(t.open(FileIdx(0), 0).unwrap()).await;
    assert!(got == fx.data[..], "bytes differ after reload");
    eng.shutdown().await;
}

/// A stream that got its handle just before an idle unload took the torrent is
/// refused by that stale handle, and `reload` loads the torrent again so the
/// stream still opens (CDX-6: the next stream reloads transparently).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stream_racing_an_idle_unload_reloads() {
    let fx = Fixture::new(64 * 1024, &[512 * 1024], 32);
    let link = Link::Torrent(swarm(&fx).await);
    let eng = Engine::start_with_store(
        EngineConfig {
            pause_after: Duration::from_millis(200),
            sleep_after: Duration::from_millis(100),
            idle_unload: Some(Duration::from_millis(100)),
            ..cfg()
        },
        Arc::new(MemStore::default()),
    )
    .await;
    let (stale, _) = eng
        .add_link_with_outcome(&link, Default::default())
        .await
        .unwrap();
    let running = eng.reload(&stale).await.unwrap();
    assert!(
        Arc::ptr_eq(running.meta(), stale.meta()),
        "reloaded while running"
    );
    drop(running);
    eventually("the idle torrent stayed loaded", 15, || {
        eng.get(&fx.info_hash).is_none()
    })
    .await;
    assert!(matches!(
        stale.open(FileIdx(0), 0),
        Err(EngineError::ShuttingDown)
    ));
    let t = eng.reload(&stale).await.unwrap();
    let got = read_all(t.open(FileIdx(0), 0).unwrap()).await;
    assert!(got == fx.data[..], "bytes differ after reload");
    eng.shutdown().await;
}

/// A temporary torrent plays like any other but is never stored, and it is
/// removed once idle for `temporary_linger`; an open stream keeps it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_temporary_torrent_is_not_stored_and_goes_once_idle() {
    let fx = Fixture::new(64 * 1024, &[512 * 1024 + 3], 41);
    let link = Link::Torrent(swarm(&fx).await);
    let eng = Engine::start_with_store(
        EngineConfig {
            sleep_after: Duration::from_millis(100),
            temporary_linger: Duration::from_millis(100),
            ..cfg()
        },
        Arc::new(MemStore::default()),
    )
    .await;
    let temporary = seedpipe_engine::AddOptions {
        temporary: true,
        ..Default::default()
    };
    let (t, created) = eng
        .add_link_with_details(&link, temporary, Default::default())
        .await
        .unwrap();
    assert!(created && t.is_temporary());
    assert_eq!(eng.stored_count(), 0);
    assert_eq!(eng.persisted(&fx.info_hash), None);
    assert!(matches!(
        eng.set_resume_time(fx.info_hash, 0, 1000, None).await,
        Err(EngineError::Temporary)
    ));

    let mut open = t.open(FileIdx(0), 0).unwrap();
    open.next().await.unwrap().unwrap();
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert!(
        eng.get(&fx.info_hash).is_some(),
        "removed under an open stream"
    );
    drop(open);
    drop(t);
    eventually("the idle temporary torrent stayed", 15, || {
        eng.entry(&fx.info_hash).is_none()
    })
    .await;
    assert_eq!(eng.stored_count(), 0);
    eng.shutdown().await;
}

/// An add without the flag keeps a temporary torrent: it is stored from then
/// on and stays when idle. A temporary add leaves a kept torrent kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_ordinary_add_keeps_a_temporary_torrent() {
    let fx = Fixture::new(64 * 1024, &[256 * 1024], 42);
    let link = Link::Torrent(swarm(&fx).await);
    let eng = Engine::start_with_store(
        EngineConfig {
            sleep_after: Duration::from_millis(100),
            temporary_linger: Duration::from_millis(100),
            ..cfg()
        },
        Arc::new(MemStore::default()),
    )
    .await;
    let temporary = || seedpipe_engine::AddOptions {
        temporary: true,
        ..Default::default()
    };
    let (t, _) = eng
        .add_link_with_details(&link, temporary(), Default::default())
        .await
        .unwrap();
    assert!(t.is_temporary());
    let (kept, created) = eng
        .add_link_with_details(&link, Default::default(), Default::default())
        .await
        .unwrap();
    assert!(!created && !kept.is_temporary());
    assert_eq!(eng.persisted(&fx.info_hash), Some(true));

    let (again, _) = eng
        .add_link_with_details(&link, temporary(), Default::default())
        .await
        .unwrap();
    assert!(!again.is_temporary());
    drop((t, kept, again));
    tokio::time::sleep(Duration::from_secs(7)).await;
    assert!(
        eng.entry(&fx.info_hash).is_some(),
        "a kept torrent was removed"
    );
    eng.shutdown().await;
}
