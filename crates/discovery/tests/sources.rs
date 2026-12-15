#![allow(clippy::unwrap_used)]

use std::{
    collections::HashSet,
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};

use futures::StreamExt;
use seedpipe_discovery::{
    ManualSource, Origin, PeerBook, PeerSource, PexSource, SourceCtx, discover,
};
use seedpipe_wire::Id20;

fn peer(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

#[tokio::test]
async fn merged_sources_deduplicate_and_filter_invalid_candidates() {
    let expected = peer(5555);
    let manual = ManualSource::new(vec![expected, peer(0)]);
    let pex = PexSource::new();
    let sources: Vec<Arc<dyn PeerSource>> = vec![Arc::new(manual), Arc::new(pex.clone())];
    let info = Id20::new([12; 20]);
    let mut candidates = discover(
        info,
        SourceCtx {
            peer_id: Id20::new([3; 20]),
            port: 6881,
            stats: None,
        },
        &sources,
    );
    let public = SocketAddr::from(([198, 51, 100, 7], 3333));
    pex.submit(info, public);
    pex.submit(Id20::new([8; 20]), peer(4444));
    pex.submit(info, public);
    let mut seen = vec![
        candidates.next().await.unwrap(),
        candidates.next().await.unwrap(),
    ];
    seen.sort_unstable_by_key(|&(addr, _)| addr);
    // Each comes with its source's origin.
    assert_eq!(seen, [(peer(5555), Origin::Other), (public, Origin::Pex)]);
}

/// A tracker that names one address once told to.
struct LateTracker(SocketAddr, Arc<tokio::sync::Notify>);

impl PeerSource for LateTracker {
    fn start(&self, _: Id20, _: SourceCtx) -> futures::stream::BoxStream<'static, SocketAddr> {
        let (addr, go) = (self.0, self.1.clone());
        futures::stream::once(async move {
            go.notified().await;
            addr
        })
        .boxed()
    }

    fn origin(&self) -> Origin {
        Origin::Tracker
    }
}

/// An address PEX named first comes again when a tracker names it, so the
/// book moves it to the tracker's dial class; a later PEX repeat does not.
#[tokio::test]
async fn a_repeat_from_a_better_source_comes_through() {
    let addr = SocketAddr::from(([198, 51, 100, 8], 6881));
    let other = SocketAddr::from(([198, 51, 100, 9], 6881));
    let pex = PexSource::new();
    let go = Arc::new(tokio::sync::Notify::new());
    let sources: Vec<Arc<dyn PeerSource>> = vec![
        Arc::new(pex.clone()),
        Arc::new(LateTracker(addr, go.clone())),
    ];
    let info = Id20::new([14; 20]);
    let ctx = SourceCtx {
        peer_id: Id20::new([3; 20]),
        port: 6881,
        stats: None,
    };
    let mut candidates = discover(info, ctx, &sources);
    let mut book = PeerBook::new(8);
    pex.submit(info, addr);
    let (a, origin) = candidates.next().await.unwrap();
    assert_eq!((a, origin), (addr, Origin::Pex));
    book.add_from(a, origin);
    go.notify_one();
    pex.submit(info, other);
    let mut got = Vec::new();
    let wait = Duration::from_secs(1);
    while let Ok(Some((a, origin))) = tokio::time::timeout(wait, candidates.next()).await {
        got.push((a, origin));
        book.add_from(a, origin);
    }
    assert_eq!(book.origin(addr), Origin::Tracker, "{got:?}");
    // A worse source's repeat is still dropped.
    let third = SocketAddr::from(([198, 51, 100, 10], 6881));
    pex.submit(info, addr);
    pex.submit(info, third);
    assert_eq!(candidates.next().await, Some((third, Origin::Pex)));
}

/// CORE-24: loopback and link-local candidates are dialled only from configured
/// sources (manual peers, a tracker on this host or link), never from PEX, the
/// DHT or a remote tracker.
#[tokio::test]
async fn local_candidates_come_only_from_configured_sources() {
    let manual_local = peer(5555);
    let pex = PexSource::new();
    let sources: Vec<Arc<dyn PeerSource>> = vec![
        Arc::new(ManualSource::new(vec![manual_local])),
        Arc::new(pex.clone()),
    ];
    let info = Id20::new([13; 20]);
    let mut candidates = discover(
        info,
        SourceCtx {
            peer_id: Id20::new([3; 20]),
            port: 6881,
            stats: None,
        },
        &sources,
    )
    .map(|(addr, _)| addr);
    for local in [
        "127.0.0.1:80",
        "127.8.0.1:80",
        "169.254.10.20:80",
        "[::1]:80",
        "[fe80::1]:80",
        "[::ffff:127.0.0.1]:80",
        "[::ffff:169.254.0.1]:80",
    ] {
        pex.submit(info, local.parse().unwrap());
    }
    let lan = SocketAddr::from(([192, 168, 1, 20], 6881));
    pex.submit(info, lan);
    let mut seen = vec![
        candidates.next().await.unwrap(),
        candidates.next().await.unwrap(),
    ];
    seen.sort_unstable();
    assert_eq!(
        seen,
        [manual_local, lan],
        "LAN peers are kept, local ones dropped"
    );

    use seedpipe_discovery::TrackerSource;
    let remote = TrackerSource::new(["http://tracker.example/announce".parse().unwrap()]);
    assert!(!remote.await.unwrap().local());
    let on_host = TrackerSource::new(["udp://127.0.0.1:6969".parse().unwrap()]);
    assert!(on_host.await.unwrap().local());
}

#[test]
fn peer_book_backs_off_and_prioritizes_last_good() {
    let now = Instant::now();
    let mut book = PeerBook::new(2);
    assert!(book.add(peer(1)));
    assert!(book.add(peer(2)));
    book.record_failure(peer(1), now);
    assert_eq!(book.candidates(now), [peer(2)]);
    book.record_success(peer(1), now);
    assert_eq!(
        book.candidates(now + Duration::from_secs(5)),
        [peer(1), peer(2)]
    );
    book.ban(peer(1));
    assert_eq!(book.candidates(now), [peer(2)]);
}

/// The book keeps how each address last connected, survives what reorders
/// the address (a demotion, a lost good standing), forgets it when told, and
/// keeps it under the IPv4 form of a mapped address.
#[test]
fn peer_book_remembers_and_forgets_how_a_peer_answered() {
    use seedpipe_wire::Route;
    let now = Instant::now();
    let mut book = PeerBook::new(4);
    let plain = Route::new(true, false);
    let utp = Route::new(false, true);
    assert!(book.add(peer(1)));
    assert!(book.add(peer(2)));
    assert_eq!(book.route(peer(1)), Route::default());
    book.set_route(peer(1), plain);
    book.set_route(peer(2), utp);
    book.set_route(peer(3), plain);
    assert_eq!(book.route(peer(3)), Route::default(), "not in the book");
    book.demote(peer(1), Duration::from_secs(1), now);
    book.forget_good(peer(2));
    book.record_failure(peer(2), now);
    assert_eq!((book.route(peer(1)), book.route(peer(2))), (plain, utp));
    let mapped: SocketAddr = "[::ffff:127.0.0.1]:2".parse().unwrap();
    assert_eq!(book.route(mapped), utp);
    book.set_route(peer(2), Route::default());
    assert_eq!(book.route(peer(2)), Route::default());
    assert_eq!(Route::from_bits(plain.to_bits() | 0x80), plain);
}

#[test]
fn peer_book_caps_backoff_when_asked() {
    let now = Instant::now();
    let mut book = PeerBook::new(2);
    assert!(book.add(peer(1)));
    assert!(book.add(peer(2)));
    for _ in 0..5 {
        book.record_failure(peer(1), now);
        book.record_failure_within(peer(2), now, Duration::from_secs(4));
    }
    // 16 s for the fifth failure; capped at 4 s.
    let later = now + Duration::from_secs(4);
    assert_eq!(book.candidates(later), [peer(2)]);
    assert!(book.candidates(later - Duration::from_millis(1)).is_empty());
    assert_eq!(book.candidates(now + Duration::from_secs(16)).len(), 2);
    // Its failures still count: an uncapped failure next backs off in full.
    book.record_failure(peer(2), later);
    assert_eq!(book.candidates(later + Duration::from_secs(31)), [peer(1)]);
    assert_eq!(book.candidates(later + Duration::from_secs(32)).len(), 2);
}

#[tokio::test]
async fn tracker_candidates_drive_verified_magnet_retrieval() {
    use seedpipe_discovery::{TrackerSource, resolve_metadata};
    use seedpipe_wire::extended::{
        ExtendedMessage,
        handshake::ExtendedHandshake,
        ut_metadata::{UtMetadata, UtMetadataData},
    };
    use seedpipe_wire::{
        Capabilities, Control, Dialer, Frame, Handshake, Message, PeerConnection, Role,
        TcpTransport,
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        time::timeout,
    };

    // SHA-1 of the exact bencoded info dictionary below.
    let info = "5b8d48378a10377e5face74072e03ac1c519c838".parse().unwrap();
    let payload = b"d4:name7:fixturee";
    let tracker = TcpListener::bind(peer(0)).await.unwrap();
    let seeder = TcpListener::bind(peer(0)).await.unwrap();
    let seeder_port = seeder.local_addr().unwrap().port();

    let urls = [
        format!("http://{}/announce", tracker.local_addr().unwrap())
            .parse()
            .unwrap(),
        "http://127.0.0.1:1/announce".parse().unwrap(),
    ];
    let sources: Vec<Arc<dyn PeerSource>> = vec![Arc::new(TrackerSource::new(urls).await.unwrap())];
    let context = SourceCtx {
        peer_id: Id20::new([1; 20]),
        port: 6881,
        stats: None,
    };
    let dialer = Dialer::desktop(Arc::new(TcpTransport), None);

    let announce = async {
        let (mut socket, _) = tracker.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            request.push(socket.read_u8().await.unwrap());
        }
        assert!(String::from_utf8_lossy(&request).contains("left=1"));
        let mut body = b"d8:intervali1800e5:peers6:".to_vec();
        body.extend_from_slice(&[127, 0, 0, 1]);
        body.extend_from_slice(&seeder_port.to_be_bytes());
        body.push(b'e');
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        socket.write_all(response.as_bytes()).await.unwrap();
        socket.write_all(&body).await.unwrap();
    };
    let seed = async {
        let (socket, _) = seeder.accept().await.unwrap();
        let caps = Capabilities {
            extended: true,
            ..Capabilities::default()
        };
        let local = Handshake::new(info, Id20::new([2; 20]), caps);
        let mut peer = PeerConnection::open(socket, &local, Role::Inbound)
            .await
            .unwrap();
        assert!(matches!(
            peer.receive().await.unwrap(),
            Frame::Control(Control::Base(Message::Extended(
                ExtendedMessage::Handshake(_)
            )))
        ));
        let mut hello = ExtendedHandshake::new();
        hello.metadata_size = Some(payload.len() as u32);
        peer.send(&Message::Extended(ExtendedMessage::Handshake(hello)))
            .await
            .unwrap();
        assert!(matches!(
            peer.receive().await.unwrap(),
            Frame::Control(Control::Base(Message::Extended(
                ExtendedMessage::UtMetadata(UtMetadata::Request(0))
            )))
        ));
        let data = UtMetadataData::from_bytes(0, payload.len() as u32, (&payload[..]).into());
        peer.send(&Message::Extended(ExtendedMessage::UtMetadata(
            UtMetadata::Data(data),
        )))
        .await
        .unwrap();
    };

    let ((), (), metadata) = timeout(Duration::from_secs(4), async {
        tokio::join!(
            announce,
            seed,
            resolve_metadata(info, context, &sources, &dialer, Duration::from_secs(3))
        )
    })
    .await
    .unwrap();
    assert_eq!(metadata.unwrap(), payload);
}

#[test]
fn full_peer_book_replaces_failing_entries_but_keeps_healthy_ones() {
    let now = Instant::now();
    let mut book = PeerBook::new(2);
    assert!(book.add(peer(1)));
    assert!(book.add(peer(2)));
    assert!(!book.add(peer(3)), "untried entries are not evicted");
    book.record_failure(peer(1), now);
    assert!(book.add(peer(3)), "a failing entry makes room");
    let mut all = book.candidates(now + Duration::from_secs(120));
    all.sort_unstable();
    assert_eq!(all, [peer(2), peer(3)]);
    book.ban(peer(2));
    assert!(!book.add(peer(2)), "banned peers stay out");
    assert!(book.add(peer(4)), "a ban frees its slot");
}

#[test]
fn peer_book_treats_mapped_ipv6_as_ipv4() {
    let mut book = PeerBook::new(4);
    let mapped: SocketAddr = "[::ffff:127.0.0.1]:7".parse().unwrap();
    assert!(book.add(mapped));
    assert!(!book.add(peer(7)));
}

#[tokio::test(start_paused = true)]
async fn resolve_reports_no_peers_once_manual_sources_are_exhausted() {
    use seedpipe_discovery::resolve_metadata;
    use seedpipe_wire::{Dialer, MetadataError, TcpTransport};
    // Port 1 on loopback refuses connections immediately.
    let sources: Vec<Arc<dyn PeerSource>> = vec![Arc::new(ManualSource::new(vec![peer(1)]))];
    let dialer = Dialer::desktop(Arc::new(TcpTransport), None);
    let result = resolve_metadata(
        Id20::new([5; 20]),
        SourceCtx {
            peer_id: Id20::new([6; 20]),
            port: 6881,
            stats: None,
        },
        &sources,
        &dialer,
        Duration::from_secs(60),
    )
    .await;
    assert!(matches!(result, Err(MetadataError::NoPeers)), "{result:?}");
}

#[tokio::test(start_paused = true)]
async fn resolve_reports_its_progress_and_the_last_dial_error() {
    use seedpipe_discovery::{MetadataProgress, resolve_metadata_with_progress};
    use seedpipe_wire::{Dialer, TcpTransport};
    let sources: Vec<Arc<dyn PeerSource>> = vec![Arc::new(ManualSource::new(vec![peer(1)]))];
    let dialer = Dialer::desktop(Arc::new(TcpTransport), None);
    let progress = MetadataProgress::default();
    assert_eq!(progress.last_error(), None);
    let result = resolve_metadata_with_progress(
        Id20::new([5; 20]),
        SourceCtx {
            peer_id: Id20::new([6; 20]),
            port: 6881,
            stats: None,
        },
        &sources,
        &dialer,
        Duration::from_secs(60),
        &progress,
    )
    .await;
    assert!(result.is_err());
    assert_eq!(progress.connected(), 0);
    let error = progress.last_error().expect("the refused dial is reported");
    assert!(error.starts_with(&peer(1).to_string()), "{error}");
}

/// Peer A has no metadata but reports peer B over PEX; B serves the metadata.
#[tokio::test]
async fn resolve_dials_peers_learned_over_pex_from_a_manual_peer() {
    use librqbit_sha1_wrapper::{ISha1, Sha1};
    use seedpipe_discovery::resolve_metadata;
    use seedpipe_wire::{
        Capabilities, Control, Dialer, Frame, Handshake, Message, PeerConnection, Role,
        TcpTransport,
        extended::{
            ExtendedMessage,
            handshake::ExtendedHandshake,
            ut_metadata::{UtMetadata, UtMetadataData},
            ut_pex::UtPex,
        },
    };
    use tokio::net::TcpListener;

    let metadata = b"d4:name4:teste".to_vec();
    let mut sha1 = Sha1::new();
    sha1.update(&metadata);
    let info_hash = Id20::new(sha1.finish());
    let caps = Capabilities {
        extended: true,
        ..Capabilities::default()
    };
    let seeder = Handshake::new(info_hash, Id20::new([9; 20]), caps);
    let a = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let b = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a_addr = a.local_addr().unwrap();
    let b_addr = b.local_addr().unwrap();

    tokio::spawn(async move {
        let (io, _) = a.accept().await.unwrap();
        let mut peer = PeerConnection::open(io, &seeder, Role::Inbound)
            .await
            .unwrap();
        while !matches!(
            peer.receive().await.unwrap(),
            Frame::Control(Control::Base(Message::Extended(
                ExtendedMessage::Handshake(_)
            )))
        ) {}
        let hello = ExtendedHandshake::new();
        peer.send(&Message::Extended(ExtendedMessage::Handshake(hello)))
            .await
            .unwrap();
        let pex = UtPex::from_addrs(std::iter::once(b_addr), std::iter::empty());
        peer.send(&Message::Extended(ExtendedMessage::UtPex(
            pex.as_borrowed(),
        )))
        .await
        .unwrap();
        // Close without ever offering metadata.
    });
    let served = metadata.clone();
    tokio::spawn(async move {
        let (io, _) = b.accept().await.unwrap();
        let mut peer = PeerConnection::open(io, &seeder, Role::Inbound)
            .await
            .unwrap();
        loop {
            match peer.receive().await {
                Ok(Frame::Control(Control::Base(Message::Extended(
                    ExtendedMessage::Handshake(_),
                )))) => {
                    let mut hello = ExtendedHandshake::new();
                    hello.metadata_size = Some(served.len() as u32);
                    peer.send(&Message::Extended(ExtendedMessage::Handshake(hello)))
                        .await
                        .unwrap();
                }
                Ok(Frame::Control(Control::Base(Message::Extended(
                    ExtendedMessage::UtMetadata(UtMetadata::Request(0)),
                )))) => {
                    let data =
                        UtMetadataData::from_bytes(0, served.len() as u32, (&served[..]).into());
                    peer.send(&Message::Extended(ExtendedMessage::UtMetadata(
                        UtMetadata::Data(data),
                    )))
                    .await
                    .unwrap();
                }
                Ok(_) => {}
                Err(_) => return,
            }
        }
    });

    let sources: Vec<Arc<dyn PeerSource>> = vec![Arc::new(ManualSource::new(vec![a_addr]))];
    let dialer = Dialer::desktop(Arc::new(TcpTransport), None);
    let result = resolve_metadata(
        info_hash,
        SourceCtx {
            peer_id: Id20::new([6; 20]),
            port: 6881,
            stats: None,
        },
        &sources,
        &dialer,
        Duration::from_secs(10),
    )
    .await;
    assert_eq!(result.unwrap(), metadata);
}

#[test]
fn ban_overflow_forgets_only_the_oldest_ban() {
    let mut book = PeerBook::new(2);
    book.ban(peer(1));
    book.ban(peer(2));
    book.ban(peer(3));
    assert!(book.add(peer(1)), "the oldest ban expired");
    assert!(!book.add(peer(2)));
    assert!(!book.add(peer(3)));
}

/// CORE-6, CDX-7: trackers hear the torrent's real transfer, once per interval
/// however often discovery restarts, also without a listening port (port 0),
/// and `stopped` when the torrent leaves.
#[tokio::test]
async fn trackers_get_honest_stats_once_per_interval_and_a_stopped() {
    use seedpipe_discovery::{TrackerSource, Transfer, TransferStats};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        time::timeout,
    };

    struct Fixed;
    impl TransferStats for Fixed {
        fn transfer(&self) -> Transfer {
            Transfer {
                uploaded: 5,
                downloaded: 7,
                left: 11,
            }
        }
    }

    let tracker = TcpListener::bind(peer(0)).await.unwrap();
    let url = format!("http://{}/announce", tracker.local_addr().unwrap());
    let (heard, mut requests) = tokio::sync::mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = tracker.accept().await.unwrap();
            let heard = heard.clone();
            tokio::spawn(async move {
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let Ok(byte) = socket.read_u8().await else {
                        return;
                    };
                    request.push(byte);
                }
                let text = String::from_utf8_lossy(&request);
                let _ = heard.send(text.lines().next().unwrap_or_default().to_owned());
                let mut body = b"d8:intervali1800e5:peers6:".to_vec();
                body.extend_from_slice(&[198, 51, 100, 9, 0x1a, 0xe1]);
                body.push(b'e');
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            });
        }
    });

    let source = TrackerSource::new([url.parse().unwrap()]).await.unwrap();
    let context = SourceCtx {
        peer_id: Id20::new([4; 20]),
        port: 0,
        stats: Some(Arc::new(Fixed)),
    };
    let info = Id20::new([14; 20]);
    let mut first = source.start(info, context.clone());
    let found = timeout(Duration::from_secs(5), first.next()).await.unwrap();
    assert_eq!(found, Some("198.51.100.9:6881".parse().unwrap()));
    let started = requests.recv().await.unwrap();
    for field in [
        "uploaded=5",
        "downloaded=7",
        "left=11",
        "port=0",
        "event=started",
    ] {
        assert!(started.contains(field), "{field} missing: {started}");
    }

    // A restart of discovery (a stalled stream pokes it) joins the announcer.
    let _second = source.start(info, context);
    drop(first);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        requests.try_recv().is_err(),
        "re-announced within the interval"
    );

    source.stop().await;
    let stopped = timeout(Duration::from_secs(5), requests.recv())
        .await
        .unwrap()
        .unwrap();
    for field in ["event=stopped", "uploaded=5", "downloaded=7", "left=11"] {
        assert!(stopped.contains(field), "{field} missing: {stopped}");
    }
}

/// A tracker that answers every announce with `peers` (compact IPv4).
async fn compact_tracker(peers: Vec<SocketAddr>) -> String {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    let tracker = TcpListener::bind(peer(0)).await.unwrap();
    let url = format!("http://{}/announce", tracker.local_addr().unwrap());
    let mut list = Vec::new();
    for p in &peers {
        let SocketAddr::V4(p) = p else { unreachable!() };
        list.extend_from_slice(&p.ip().octets());
        list.extend_from_slice(&p.port().to_be_bytes());
    }
    let mut body = format!("d8:intervali1800e5:peers{}:", list.len()).into_bytes();
    body.extend_from_slice(&list);
    body.push(b'e');
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = tracker.accept().await.unwrap();
            let body = body.clone();
            tokio::spawn(async move {
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let Ok(byte) = socket.read_u8().await else {
                        return;
                    };
                    request.push(byte);
                }
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            });
        }
    });
    url
}

/// A listener that reads late (its dials are pending) still gets every peer a
/// tracker returned, and one that joins the running announcer starts with them.
#[tokio::test]
async fn a_slow_listener_gets_every_tracker_peer() {
    use seedpipe_discovery::TrackerSource;
    use std::collections::HashSet;
    use tokio::time::timeout;

    let peers: Vec<SocketAddr> = (0..200u16)
        .map(|i| SocketAddr::from(([198, 51, 100, (i % 250) as u8], 7000 + i)))
        .collect();
    let url = compact_tracker(peers.clone()).await;
    let source = TrackerSource::new([url.parse().unwrap()]).await.unwrap();
    let context = SourceCtx {
        peer_id: Id20::new([6; 20]),
        port: 6881,
        stats: None,
    };
    let info = Id20::new([16; 20]);
    let want: HashSet<SocketAddr> = peers.into_iter().collect();
    let read_all = |mut stream: futures::stream::BoxStream<'static, SocketAddr>| async move {
        let mut seen = HashSet::new();
        while seen.len() < 200 {
            let Ok(Some(addr)) = timeout(Duration::from_secs(5), stream.next()).await else {
                break;
            };
            seen.insert(addr);
        }
        seen
    };

    let first = source.start(info, context.clone());
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(read_all(first).await, want);
    let joined = source.start(info, context);
    assert_eq!(read_all(joined).await, want);
}

/// Trackers of no supported scheme give no peers at once, instead of a stream
/// that never ends (discovery would wait out its timeout).
#[tokio::test]
async fn unsupported_trackers_end_at_once() {
    use seedpipe_discovery::TrackerSource;
    let source = TrackerSource::new(["wss://tracker.example/announce".parse().unwrap()])
        .await
        .unwrap();
    let mut peers = source.start(
        Id20::new([17; 20]),
        SourceCtx {
            peer_id: Id20::new([7; 20]),
            port: 6881,
            stats: None,
        },
    );
    let next = tokio::time::timeout(Duration::from_secs(1), peers.next()).await;
    assert_eq!(next.ok(), Some(None));
}

/// Every first announce to a UDP tracker says `started`, over IPv4 and IPv6 alike,
/// whatever the torrent's other trackers do.
#[tokio::test]
async fn each_udp_announce_of_the_first_round_says_started() {
    use seedpipe_discovery::TrackerSource;
    use tokio::net::UdpSocket;

    let v4 = UdpSocket::bind(peer(0)).await.unwrap();
    let port = v4.local_addr().unwrap().port();
    let v6 = UdpSocket::bind(SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, port)))
        .await
        .ok();
    let (heard, mut events) = tokio::sync::mpsc::unbounded_channel::<(bool, u32)>();
    for socket in std::iter::once(v4).chain(v6) {
        let heard = heard.clone();
        tokio::spawn(async move {
            let ipv6 = socket.local_addr().unwrap().is_ipv6();
            let mut buf = [0u8; 1500];
            loop {
                let (n, from) = socket.recv_from(&mut buf).await.unwrap();
                let action = u32::from_be_bytes(buf[8..12].try_into().unwrap());
                let mut answer = Vec::new();
                answer.extend_from_slice(&action.to_be_bytes());
                answer.extend_from_slice(&buf[12..16]);
                match action {
                    0 => answer.extend_from_slice(&42u64.to_be_bytes()),
                    1 if n >= 98 => {
                        let event = u32::from_be_bytes(buf[80..84].try_into().unwrap());
                        let _ = heard.send((ipv6, event));
                        for field in [1800u32, 0, 0] {
                            answer.extend_from_slice(&field.to_be_bytes());
                        }
                    }
                    _ => continue,
                }
                let _ = socket.send_to(&answer, from).await;
            }
        });
    }
    drop(heard);
    let urls = [
        format!("udp://localhost:{port}").parse().unwrap(),
        // Fails and retries: its requests must not use up the UDP tracker's `started`.
        "http://127.0.0.1:1/announce".parse().unwrap(),
    ];
    let source = TrackerSource::new(urls).await.unwrap();
    let _peers = source.start(
        Id20::new([18; 20]),
        SourceCtx {
            peer_id: Id20::new([8; 20]),
            port: 6881,
            stats: None,
        },
    );
    let mut first_round = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    while let Ok(Some(event)) = tokio::time::timeout_at(deadline, events.recv()).await {
        first_round.push(event);
    }
    assert!(!first_round.is_empty(), "the UDP tracker heard nothing");
    assert!(
        first_round.iter().all(|&(_, event)| event == 2),
        "an announce of the first round lacks started: {first_round:?}"
    );
}

/// PARITY-15: after a network change the next start announces afresh (the
/// swarm learns the new address) rather than joining the running announcer.
#[tokio::test]
async fn a_network_change_makes_the_next_start_announce_afresh() {
    use seedpipe_discovery::TrackerSource;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        time::timeout,
    };

    let tracker = TcpListener::bind(peer(0)).await.unwrap();
    let url = format!("http://{}/announce", tracker.local_addr().unwrap());
    let (heard, mut requests) = tokio::sync::mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = tracker.accept().await.unwrap();
            let heard = heard.clone();
            tokio::spawn(async move {
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let Ok(byte) = socket.read_u8().await else {
                        return;
                    };
                    request.push(byte);
                }
                let text = String::from_utf8_lossy(&request);
                let _ = heard.send(text.lines().next().unwrap_or_default().to_owned());
                let body = b"d8:intervali1800e5:peers0:e";
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(body).await;
            });
        }
    });

    let source = TrackerSource::new([url.parse().unwrap()]).await.unwrap();
    let context = SourceCtx {
        peer_id: Id20::new([4; 20]),
        port: 6881,
        stats: None,
    };
    let info = Id20::new([15; 20]);
    let _first = source.start(info, context.clone());
    let first = timeout(Duration::from_secs(5), requests.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(first.contains("event=started"), "{first}");
    let _joined = source.start(info, context.clone());
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        requests.try_recv().is_err(),
        "a restart joins the announcer"
    );

    source.network_changed();
    let _fresh = source.start(info, context);
    let again = timeout(Duration::from_secs(5), requests.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(again.contains("info_hash="), "{again}");
    assert!(!again.contains("event=stopped"), "left the swarm: {again}");
}

/// CORE-18: with a SOCKS5 proxy, HTTP trackers are asked through it, UDP
/// trackers not at all, and a proxy that is down means no announce rather
/// than a direct one.
#[cfg(feature = "proxy")]
#[tokio::test]
async fn trackers_go_through_the_proxy_or_nowhere() {
    use seedpipe_discovery::{TrackerEgress, TrackerSource};
    use seedpipe_wire::{Egress, Socks5Proxy};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream, UdpSocket},
        time::timeout,
    };

    let tracker = TcpListener::bind(peer(0)).await.unwrap();
    let tracker_addr = tracker.local_addr().unwrap();
    let (heard, mut requests) = tokio::sync::mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = tracker.accept().await.unwrap();
            let heard = heard.clone();
            tokio::spawn(async move {
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let Ok(byte) = socket.read_u8().await else {
                        return;
                    };
                    request.push(byte);
                }
                let _ = heard.send(String::from_utf8_lossy(&request).into_owned());
                let mut body = b"d8:intervali1800e5:peers6:".to_vec();
                body.extend_from_slice(&[198, 51, 100, 9, 0x1a, 0xe1]);
                body.push(b'e');
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            });
        }
    });
    // A UDP tracker that must never hear from us.
    let udp_tracker = UdpSocket::bind(peer(0)).await.unwrap();
    let udp_url = format!("udp://{}", udp_tracker.local_addr().unwrap());

    // A SOCKS5 proxy without authentication that relays to the tracker and
    // reports each connection it carried.
    let proxy = TcpListener::bind(peer(0)).await.unwrap();
    let proxy_addr = proxy.local_addr().unwrap();
    let (carried, mut via_proxy) = tokio::sync::mpsc::unbounded_channel::<()>();
    tokio::spawn(async move {
        loop {
            let (mut client, _) = proxy.accept().await.unwrap();
            let carried = carried.clone();
            tokio::spawn(async move {
                let mut greeting = [0; 2];
                client.read_exact(&mut greeting).await.unwrap();
                let mut methods = vec![0; usize::from(greeting[1])];
                client.read_exact(&mut methods).await.unwrap();
                client.write_all(&[5, 0]).await.unwrap();
                let mut head = [0; 4];
                client.read_exact(&mut head).await.unwrap();
                let target = match head[3] {
                    1 => {
                        let mut ip = [0; 4];
                        client.read_exact(&mut ip).await.unwrap();
                        let port = client.read_u16().await.unwrap();
                        SocketAddr::from((ip, port))
                    }
                    3 => {
                        let len = client.read_u8().await.unwrap();
                        let mut name = vec![0; usize::from(len)];
                        client.read_exact(&mut name).await.unwrap();
                        let port = client.read_u16().await.unwrap();
                        let name = String::from_utf8(name).unwrap();
                        SocketAddr::new(name.parse().unwrap(), port)
                    }
                    other => panic!("address type {other}"),
                };
                assert_eq!(target, tracker_addr);
                let _ = carried.send(());
                let mut upstream = TcpStream::connect(target).await.unwrap();
                client
                    .write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 1])
                    .await
                    .unwrap();
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            });
        }
    });

    let urls = || {
        [
            format!("http://{tracker_addr}/announce").parse().unwrap(),
            udp_url.parse().unwrap(),
        ]
    };
    let via = |addr: SocketAddr| TrackerEgress {
        egress: Egress::Socks5(Socks5Proxy::parse(&format!("socks5://{addr}")).unwrap()),
        udp_device: None,
    };
    let context = SourceCtx {
        peer_id: Id20::new([4; 20]),
        port: 0,
        stats: None,
    };
    let info = Id20::new([15; 20]);
    let source = TrackerSource::new_via(urls(), &via(proxy_addr))
        .await
        .unwrap();
    let mut peers = source.start(info, context.clone());
    let found = timeout(Duration::from_secs(5), peers.next()).await.unwrap();
    assert_eq!(found, Some("198.51.100.9:6881".parse().unwrap()));
    assert!(
        via_proxy.recv().await.is_some(),
        "announced through the proxy"
    );
    assert!(requests.recv().await.unwrap().contains("info_hash="));
    let mut buf = [0; 64];
    let udp_heard = timeout(Duration::from_millis(300), udp_tracker.recv_from(&mut buf)).await;
    assert!(udp_heard.is_err(), "the UDP tracker heard nothing");
    drop(peers);
    drop(source);
    while requests.try_recv().is_ok() {}

    // The proxy is down: nothing reaches the tracker directly.
    let down = TcpListener::bind(peer(0)).await.unwrap();
    let down_addr = down.local_addr().unwrap();
    drop(down);
    let source = TrackerSource::new_via(urls(), &via(down_addr))
        .await
        .unwrap();
    let mut peers = source.start(info, context);
    let found = timeout(Duration::from_secs(3), peers.next()).await;
    assert!(!matches!(found, Ok(Some(_))), "no peers without the proxy");
    assert!(
        timeout(Duration::from_millis(300), requests.recv())
            .await
            .is_err(),
        "the tracker heard nothing"
    );
}

#[test]
fn peers_that_failed_wait_behind_untried_ones() {
    let now = Instant::now();
    let mut book = PeerBook::new(8);
    for port in [1, 2, 3] {
        assert!(book.add(peer(port)));
    }
    assert!(book.untried(peer(1)));
    book.record_failure(peer(1), now);
    book.record_success(peer(3), now);
    assert!(!book.untried(peer(1)), "a failure ends the untried state");
    assert!(!book.untried(peer(3)), "so does an answer");
    assert!(book.untried(peer(2)));
    assert!(!book.untried(peer(9)), "not in the book");
    // Once peer 1's backoff is over: the live peer, then the untried one, then the failed one.
    let later = now + Duration::from_secs(5);
    assert_eq!(book.candidates(later), vec![peer(3), peer(2), peer(1)]);
}

/// Only a peer that finished its handshake is one to start the torrent with. One
/// that refuses the encryption we require is not even reachable.
#[tokio::test]
async fn resolve_keeps_the_addresses_that_answered() {
    use seedpipe_discovery::{MetadataProgress, resolve_metadata_with_progress};
    use seedpipe_wire::{
        BoxConn, Capabilities, Dialer, Encryption, Handshake, PeerConnection, Role, TcpTransport,
    };
    let info_hash = Id20::new([5; 20]);
    // One hangs up at once; the other finishes its handshake, then hangs up.
    let mut at = Vec::new();
    for answers in [false, true] {
        let listener = tokio::net::TcpListener::bind(peer(0)).await.unwrap();
        at.push(listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                if answers {
                    let local =
                        Handshake::new(info_hash, Id20::new([7; 20]), Capabilities::default());
                    let io: BoxConn = Box::new(stream);
                    let _ = PeerConnection::open(io, &local, Role::Inbound).await;
                }
            }
        });
    }
    for (encryption, reachable, kept) in [
        (Encryption::Off, 2, vec![at[1]]),
        (Encryption::Require, 0, vec![]),
    ] {
        let sources: Vec<Arc<dyn PeerSource>> = vec![Arc::new(ManualSource::new(at.clone()))];
        let dialer = Dialer::desktop(Arc::new(TcpTransport), None).with_encryption(encryption);
        let progress = MetadataProgress::default();
        let ctx = SourceCtx {
            peer_id: Id20::new([6; 20]),
            port: 6881,
            stats: None,
        };
        let limit = Duration::from_secs(20);
        let result = resolve_metadata_with_progress(
            info_hash,
            ctx.clone(),
            &sources,
            &dialer,
            limit,
            &progress,
        )
        .await;
        assert!(result.is_err());
        assert_eq!(progress.connected(), reachable);
        let warm = progress.take_warm();
        assert_eq!(warm.seeds(), kept);
        assert!(warm.take_connected().is_empty(), "it hung up");
        // The others go to the back of the torrent's queue.
        let failed: HashSet<_> = warm.failed().iter().copied().collect();
        let others = at.iter().copied().filter(|addr| !kept.contains(addr));
        assert_eq!(failed, others.collect());
        assert_eq!(warm.start(info_hash, ctx).count().await, 0);
        assert!(progress.take_warm().seeds().is_empty(), "taken once");
    }
}

/// A peer that refused the first try may take the second.
#[tokio::test]
async fn resolve_tries_a_failed_address_again() {
    use seedpipe_discovery::{MetadataProgress, resolve_metadata_with_progress};
    use seedpipe_wire::{Capabilities, Dialer, Handshake, PeerConnection, Role, TcpTransport};
    let info_hash = Id20::new([5; 20]);
    let listener = tokio::net::TcpListener::bind(peer(0)).await.unwrap();
    let at = listener.local_addr().unwrap();
    tokio::spawn(async move {
        drop(listener.accept().await.unwrap());
        let (stream, _) = listener.accept().await.unwrap();
        let local = Handshake::new(info_hash, Id20::new([7; 20]), Capabilities::default());
        let _ = PeerConnection::open(stream, &local, Role::Inbound).await;
    });
    let sources: Vec<Arc<dyn PeerSource>> = vec![Arc::new(ManualSource::new(vec![at]))];
    let dialer = Dialer::desktop(Arc::new(TcpTransport), None);
    let progress = MetadataProgress::default();
    let ctx = SourceCtx {
        peer_id: Id20::new([6; 20]),
        port: 6881,
        stats: None,
    };
    let limit = Duration::from_secs(10);
    let _ =
        resolve_metadata_with_progress(info_hash, ctx, &sources, &dialer, limit, &progress).await;
    assert_eq!(progress.take_warm().seeds(), &[at]);
}

#[test]
fn candidates_prefer_fast_then_seed_hints_and_hold_demoted_peers() {
    let now = Instant::now();
    let mut book = PeerBook::new(64);
    for port in 1..=40 {
        assert!(book.add(peer(port)));
    }
    book.hint(peer(30), true, false);
    book.hint(peer(20), false, true);
    book.hint(peer(10), true, true);
    book.demote(peer(5), Duration::from_secs(600), now);
    let order = book.candidates(now);
    assert_eq!(order[..3], [peer(10), peer(20), peer(30)]);
    assert!(!order.contains(&peer(5)), "demoted: held back");
    let rest: Vec<u16> = order[3..].iter().map(SocketAddr::port).collect();
    let mut sorted = rest.clone();
    sorted.sort_unstable();
    assert_ne!(rest, sorted, "equal peers are not in address order");
    // Once its wait is over, the demoted peer comes last, behind the failed.
    book.record_failure(peer(6), now);
    let later = now + Duration::from_secs(601);
    let order = book.candidates(later);
    assert_eq!(order[order.len() - 2..], [peer(6), peer(5)]);
    // A good connection later lifts the demotion.
    book.hint(peer(5), false, true);
    assert!(
        book.candidates(later)[..3].contains(&peer(5)),
        "with the fast"
    );
    // A demoted peer is the first to make room in a full book.
    let mut book = PeerBook::new(2);
    assert!(book.add(peer(1)));
    assert!(book.add(peer(2)));
    book.demote(peer(2), Duration::from_secs(600), now);
    assert!(book.add(peer(3)));
    let mut all = book.candidates(later);
    all.sort_unstable();
    assert_eq!(all, [peer(1), peer(3)]);
}

#[test]
fn claimed_seeds_rank_only_among_untried_peers_and_drop_out_on_failure() {
    let now = Instant::now();
    let mut book = PeerBook::new(64);
    for port in 1..=20 {
        assert!(book.add(peer(port)));
    }
    book.record_success(peer(1), now);
    book.claim_seed(peer(15));
    book.claim_seed(peer(16));
    let order = book.candidates(now);
    assert_eq!(order[0], peer(1), "a peer that answered before stays first");
    let mut claimed = order[1..3].to_vec();
    claimed.sort_unstable();
    assert_eq!(claimed, [peer(15), peer(16)], "then the claimed seeders");
    // A failed dial ends the claim: once its backoff is over, it waits behind
    // the fresh addresses like any other failed peer.
    book.record_failure(peer(15), now);
    book.forget_good(peer(15));
    let later = now + Duration::from_secs(120);
    assert_eq!(*book.candidates(later).last().unwrap(), peer(15));
    // A confirmed hint survives a close (the backoff), but not a failed dial.
    book.hint(peer(2), true, false);
    book.record_failure(peer(2), now);
    assert_eq!(book.candidates(later)[0], peer(2));
    book.forget_good(peer(2));
    assert_ne!(book.candidates(later)[0], peer(2));
    // A claim does not lift a slow demotion.
    book.demote(peer(3), Duration::from_secs(600), now);
    book.claim_seed(peer(3));
    let after = now + Duration::from_secs(601);
    assert_eq!(*book.candidates(after).last().unwrap(), peer(3));
}

#[test]
fn untried_peers_are_dialled_by_source_interleaved() {
    let now = Instant::now();
    let mut book = PeerBook::new(64);
    let origins = [
        Origin::Tracker,
        Origin::PexReachable,
        Origin::Pex,
        Origin::Dht,
    ];
    for (i, origin) in origins.into_iter().enumerate() {
        for n in 0..8 {
            assert!(book.add_from(peer(100 * (i as u16 + 1) + n), origin));
        }
    }
    let order: Vec<Origin> = book
        .candidates(now)
        .into_iter()
        .map(|addr| book.origin(addr))
        .collect();
    assert_eq!(order.len(), 32);
    assert_eq!(order[..2], [Origin::Tracker, Origin::PexReachable]);
    // Of the first 10 dials: 4 tracker, 3 reachable PEX, 2 PEX and 1 DHT.
    let count = |o| order[..10].iter().filter(|&&x| x == o).count();
    assert_eq!(
        origins.map(count),
        [4, 3, 2, 1],
        "classes are interleaved, not strict: {order:?}"
    );
    assert_eq!(order[9], Origin::Dht);
    // A failed tracker peer still waits behind every untried one.
    book.record_failure(peer(100), now);
    let later = now + Duration::from_secs(120);
    assert_eq!(*book.candidates(later).last().unwrap(), peer(100));
}

#[test]
fn a_dht_peer_is_not_starved_by_many_tracker_peers() {
    let now = Instant::now();
    let mut book = PeerBook::new(512);
    for n in 0..200 {
        book.add_from(peer(1000 + n), Origin::Tracker);
    }
    book.add_from(peer(7), Origin::Dht);
    let order = book.candidates(now);
    let at = order.iter().position(|&a| a == peer(7)).unwrap();
    assert_eq!(at, 4, "the DHT peer goes after 4 tracker peers");
}

#[test]
fn a_peer_named_again_keeps_its_most_promising_origin() {
    let mut book = PeerBook::new(8);
    assert!(book.add_from(peer(1), Origin::Dht));
    assert!(!book.add_from(peer(1), Origin::Pex));
    assert_eq!(book.origin(peer(1)), Origin::Pex);
    assert!(!book.add_from(peer(1), Origin::Tracker));
    assert!(!book.add_from(peer(1), Origin::Dht));
    assert!(!book.add(peer(1)));
    assert_eq!(book.origin(peer(1)), Origin::Tracker);
    assert!(book.add(peer(2)));
    assert_eq!(book.origin(peer(2)), Origin::Other);
    assert_eq!(book.origin(peer(3)), Origin::Other);
}
