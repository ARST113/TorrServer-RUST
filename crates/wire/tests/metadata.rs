#![allow(clippy::unwrap_used)]

use librqbit_sha1_wrapper::{ISha1, Sha1};
use seedpipe_wire::{
    Capabilities, Control, Frame, Handshake, Id20, Message, MetadataAssembler, MetadataError,
    MetadataRequests, PeerConnection, Role, extended, fetch_metadata,
};
use std::time::{Duration, Instant};

fn hash(data: &[u8]) -> Id20 {
    let mut hash = Sha1::new();
    hash.update(data);
    Id20::new(hash.finish())
}

#[test]
fn assembles_out_of_order_and_verifies_full_info_hash() {
    let bytes = vec![42; 16_385];
    let mut assembler = MetadataAssembler::new(hash(&bytes), bytes.len() as u32).unwrap();
    assert!(assembler.insert(1, &bytes[16_384..]).unwrap());
    assert!(!assembler.insert(1, &bytes[16_384..]).unwrap());
    assert!(matches!(
        assembler.insert(2, &[]),
        Err(MetadataError::OutOfRange(2))
    ));
    assembler.insert(0, &bytes[..16_384]).unwrap();
    assert_eq!(assembler.finish().unwrap(), bytes);

    let mut invalid = MetadataAssembler::new(Id20::new([0; 20]), 1).unwrap();
    invalid.insert(0, &[42]).unwrap();
    assert!(matches!(invalid.finish(), Err(MetadataError::HashMismatch)));
}

#[test]
fn assigns_distinct_pieces_before_hedging_a_slow_request() {
    let start = Instant::now();
    let mut requests = MetadataRequests::new(2).unwrap();
    assert_eq!(requests.next(0, start), Some(0));
    assert_eq!(requests.next(1, start), Some(1));
    assert_eq!(requests.next(2, start + Duration::from_millis(799)), None);
    assert_eq!(
        requests.next(2, start + Duration::from_millis(800)),
        Some(0)
    );
    assert!(requests.complete(2, 0));
    assert!(!requests.complete(0, 0));
    requests.release(1);
    assert_eq!(requests.next(3, start), Some(1));
}

#[tokio::test]
async fn fetches_verified_metadata_over_an_extended_peer_connection() {
    fetch_fixture(vec![37; 16_387], 1, Duration::ZERO).await;
}

#[tokio::test(start_paused = true)]
async fn measures_thirty_metadata_blocks_on_a_single_peer() {
    let depth = std::env::var("SEEDPIPE_TEST_METADATA_DEPTH")
        .map(|depth| depth.parse().unwrap())
        .unwrap_or(1);
    let start = tokio::time::Instant::now();
    fetch_fixture(vec![37; 476_983], depth, Duration::from_millis(100)).await;
    println!(
        "30 metadata blocks in {:.3} s",
        start.elapsed().as_secs_f64()
    );
}

async fn fetch_fixture(bytes: Vec<u8>, depth: usize, block_delay: Duration) {
    use extended::{
        ExtendedMessage,
        handshake::ExtendedHandshake,
        ut_metadata::{UtMetadata, UtMetadataData},
    };

    let info_hash = hash(&bytes);
    let caps = Capabilities {
        extended: true,
        ..Capabilities::default()
    };
    let caller = Handshake::new(info_hash, Id20::new([1; 20]), caps);
    let seeder = Handshake::new(info_hash, Id20::new([2; 20]), caps);
    let (client, server) = tokio::io::duplex(128);
    let fixture = bytes.clone();
    let serve = async move {
        let mut peer = PeerConnection::open(server, &seeder, Role::Inbound)
            .await
            .unwrap();
        assert!(matches!(
            peer.receive().await.unwrap(),
            Frame::Control(Control::Base(Message::Extended(
                ExtendedMessage::Handshake(_)
            )))
        ));
        let mut hello = ExtendedHandshake::new();
        hello.metadata_size = Some(fixture.len() as u32);
        peer.send(&Message::Extended(ExtendedMessage::Handshake(hello)))
            .await
            .unwrap();
        let pieces = fixture.len().div_ceil(16_384);
        let mut first = 0;
        while first < pieces {
            let end = if first == 0 {
                1
            } else {
                (first + depth).min(pieces)
            };
            for expected in first..end {
                let Frame::Control(Control::Base(Message::Extended(ExtendedMessage::UtMetadata(
                    UtMetadata::Request(piece),
                )))) = peer.receive().await.unwrap()
                else {
                    panic!("expected metadata request");
                };
                assert_eq!(piece as usize, expected);
            }
            if !block_delay.is_zero() {
                tokio::time::sleep(block_delay).await;
            }
            for piece in first..end {
                let start = piece * 16_384;
                let end = (start + 16_384).min(fixture.len());
                let data = UtMetadataData::from_bytes(
                    piece as u32,
                    fixture.len() as u32,
                    (&fixture[start..end]).into(),
                );
                peer.send(&Message::Extended(ExtendedMessage::UtMetadata(
                    UtMetadata::Data(data),
                )))
                .await
                .unwrap();
            }
            first = end;
        }
    };
    let ((), actual) = tokio::join!(
        serve,
        fetch_metadata(caller, vec![Box::new(client)], Duration::from_secs(10))
    );
    assert_eq!(actual.unwrap(), bytes);
}

/// Serve `served` as the metadata for any request, after an optional hello delay.
async fn serve_metadata(
    io: tokio::io::DuplexStream,
    local: Handshake,
    advertised: usize,
    served: Vec<u8>,
    hello_delay: Duration,
    response_delay: Duration,
) {
    use extended::{
        ExtendedMessage,
        handshake::ExtendedHandshake,
        ut_metadata::{UtMetadata, UtMetadataData},
    };
    let Ok(mut peer) = PeerConnection::open(io, &local, Role::Inbound).await else {
        return;
    };
    tokio::time::sleep(hello_delay).await;
    let mut hello = ExtendedHandshake::new();
    hello.metadata_size = Some(advertised as u32);
    if peer
        .send(&Message::Extended(ExtendedMessage::Handshake(hello)))
        .await
        .is_err()
    {
        return;
    }
    loop {
        let piece = match peer.receive().await {
            Ok(Frame::Control(Control::Base(Message::Extended(ExtendedMessage::UtMetadata(
                UtMetadata::Request(piece),
            ))))) => piece as usize,
            Ok(_) => continue,
            Err(_) => return,
        };
        tokio::time::sleep(response_delay).await;
        let start = piece * 16_384;
        let end = (start + 16_384).min(served.len());
        let data = UtMetadataData::from_bytes(
            piece as u32,
            advertised as u32,
            (&served[start..end]).into(),
        );
        if peer
            .send(&Message::Extended(ExtendedMessage::UtMetadata(
                UtMetadata::Data(data),
            )))
            .await
            .is_err()
        {
            return;
        }
    }
}

async fn fetch_with_bad_first_peer(
    bad: Vec<u8>,
    good: Vec<u8>,
    good_delay: Duration,
) -> Result<Vec<u8>, MetadataError> {
    fetch_with_delays(bad, good, good_delay, Duration::ZERO, Duration::ZERO).await
}

async fn fetch_with_delays(
    bad: Vec<u8>,
    good: Vec<u8>,
    good_delay: Duration,
    bad_response: Duration,
    good_response: Duration,
) -> Result<Vec<u8>, MetadataError> {
    let info_hash = hash(&good);
    let caps = Capabilities {
        extended: true,
        ..Capabilities::default()
    };
    let caller = Handshake::new(info_hash, Id20::new([1; 20]), caps);
    let seeder = Handshake::new(info_hash, Id20::new([2; 20]), caps);
    let (bad_client, bad_server) = tokio::io::duplex(1 << 16);
    let (good_client, good_server) = tokio::io::duplex(1 << 16);
    tokio::spawn(serve_metadata(
        bad_server,
        seeder,
        bad.len(),
        bad,
        Duration::ZERO,
        bad_response,
    ));
    let advertised = good.len();
    tokio::spawn(serve_metadata(
        good_server,
        seeder,
        advertised,
        good,
        good_delay,
        good_response,
    ));
    fetch_metadata(
        caller,
        vec![Box::new(bad_client), Box::new(good_client)],
        Duration::from_secs(10),
    )
    .await
}

#[tokio::test(start_paused = true)]
async fn recovers_from_a_peer_that_sends_corrupt_metadata() {
    let good = vec![7; 20_000];
    let mut bad = good.clone();
    bad[100] ^= 1;
    assert_eq!(
        fetch_with_bad_first_peer(bad, good.clone(), Duration::from_millis(500))
            .await
            .unwrap(),
        good
    );
}

#[tokio::test(start_paused = true)]
async fn recovers_from_a_peer_that_advertises_a_false_size() {
    let good = vec![9; 20_000];
    let bad = vec![9; 20_001];
    assert_eq!(
        fetch_with_bad_first_peer(bad, good.clone(), Duration::from_millis(500))
            .await
            .unwrap(),
        good
    );
}

#[tokio::test(start_paused = true)]
async fn reports_hash_mismatch_when_every_peer_is_bad() {
    let info_hash = hash(b"real");
    let caps = Capabilities {
        extended: true,
        ..Capabilities::default()
    };
    let caller = Handshake::new(info_hash, Id20::new([1; 20]), caps);
    let seeder = Handshake::new(info_hash, Id20::new([2; 20]), caps);
    let (client, server) = tokio::io::duplex(1 << 16);
    tokio::spawn(serve_metadata(
        server,
        seeder,
        4,
        b"fake".to_vec(),
        Duration::ZERO,
        Duration::ZERO,
    ));
    let result = fetch_metadata(caller, vec![Box::new(client)], Duration::from_secs(10)).await;
    assert!(matches!(result, Err(MetadataError::HashMismatch)));
}

#[tokio::test(start_paused = true)]
async fn identifies_the_corrupt_peer_when_both_peers_contribute() {
    let good: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
    let mut bad = good.clone();
    bad[40_000] ^= 1;
    let result = fetch_with_bad_first_peer(bad, good.clone(), Duration::ZERO).await;
    assert_eq!(result.unwrap(), good);
}

/// A slow corrupt peer forces a hedge from the honest one just before the mismatch, so
/// the honest peer's channel still holds a request when its solo attempt starts.
#[test]
fn queued_requests_do_not_evict_the_solo_suspect() {
    let good: Vec<u8> = (0..100_000u32).map(|i| (i % 241) as u8).collect();
    let mut bad = good.clone();
    bad[20_000] ^= 1;
    let caps = Capabilities {
        extended: true,
        ..Capabilities::default()
    };
    for honest_ms in [0, 10, 100] {
        for liar_ms in (700..1_000).step_by(20) {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .start_paused(true)
                .build()
                .unwrap();
            let result = runtime.block_on(async {
                let caller = Handshake::new(hash(&good), Id20::new([1; 20]), caps);
                let seeder = Handshake::new(hash(&good), Id20::new([2; 20]), caps);
                let (honest_client, honest_server) = tokio::io::duplex(1 << 16);
                let (liar_client, liar_server) = tokio::io::duplex(1 << 16);
                let respond = |ms| Duration::from_millis(ms);
                tokio::spawn(serve_metadata(
                    honest_server,
                    seeder,
                    good.len(),
                    good.clone(),
                    Duration::ZERO,
                    respond(honest_ms),
                ));
                tokio::spawn(serve_metadata(
                    liar_server,
                    seeder,
                    bad.len(),
                    bad.clone(),
                    Duration::ZERO,
                    respond(liar_ms),
                ));
                fetch_metadata(
                    caller,
                    vec![Box::new(honest_client), Box::new(liar_client)],
                    Duration::from_secs(30),
                )
                .await
            });
            assert_eq!(
                result.unwrap(),
                good,
                "honest {honest_ms} ms, liar {liar_ms} ms"
            );
        }
    }
}

/// With every session busy, the source is still polled: its dials only run then.
#[tokio::test(start_paused = true)]
async fn the_source_runs_on_while_every_session_is_busy() {
    use futures::StreamExt;
    let taken = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = taken.clone();
    let mut silent = Vec::new();
    let peers = futures::stream::iter(0..6).map(move |_| {
        count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (ours, theirs) = tokio::io::duplex(1024);
        silent.push(theirs);
        Box::new(ours) as seedpipe_wire::BoxConn
    });
    let local = Handshake::new(
        Id20::new([1; 20]),
        Id20::new([2; 20]),
        Capabilities::default(),
    );
    let fetch = seedpipe_wire::fetch_metadata_from(local, peers, Duration::from_secs(1));
    assert!(fetch.await.is_err());
    assert_eq!(taken.load(std::sync::atomic::Ordering::Relaxed), 6);
}

/// The only peer hangs up after its first piece. The next one, which comes later,
/// is asked for the rest only.
#[tokio::test(start_paused = true)]
async fn the_next_peer_goes_on_where_the_only_one_hung_up() {
    use extended::{
        ExtendedMessage,
        handshake::ExtendedHandshake,
        ut_metadata::{UtMetadata, UtMetadataData},
    };
    let bytes: Vec<u8> = (0..40_000u32).map(|i| i as u8).collect();
    let caps = Capabilities {
        extended: true,
        ..Capabilities::default()
    };
    let info_hash = hash(&bytes);
    // Serves `pieces` requests, then hangs up; returns the pieces asked for.
    let peer = |id: u8, pieces: usize, io| {
        let bytes = bytes.clone();
        async move {
            let local = Handshake::new(info_hash, Id20::new([id; 20]), caps);
            let mut peer = PeerConnection::open(io, &local, Role::Inbound)
                .await
                .unwrap();
            let mut hello = ExtendedHandshake::new();
            hello.metadata_size = Some(bytes.len() as u32);
            let hello = Message::Extended(ExtendedMessage::Handshake(hello));
            peer.send(&hello).await.unwrap();
            let mut asked = Vec::new();
            while asked.len() < pieces {
                let Ok(Frame::Control(Control::Base(Message::Extended(message)))) =
                    peer.receive().await
                else {
                    break;
                };
                let ExtendedMessage::UtMetadata(UtMetadata::Request(piece)) = message else {
                    continue;
                };
                let start = piece as usize * 16_384;
                let block = &bytes[start..(start + 16_384).min(bytes.len())];
                let data = UtMetadataData::from_bytes(piece, bytes.len() as u32, block.into());
                let data = Message::Extended(ExtendedMessage::UtMetadata(UtMetadata::Data(data)));
                peer.send(&data).await.unwrap();
                asked.push(piece);
            }
            asked
        }
    };
    let (first, theirs) = tokio::io::duplex(1 << 16);
    let first_peer = peer(2, 1, theirs);
    let (second, theirs) = tokio::io::duplex(1 << 16);
    let second_peer = peer(3, 2, theirs);
    let transports = futures::stream::unfold(Some((first, Some(second))), |next| async {
        let (io, after) = next?;
        if after.is_none() {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        Some((
            Box::new(io) as seedpipe_wire::BoxConn,
            after.map(|io| (io, None)),
        ))
    });
    let caller = Handshake::new(info_hash, Id20::new([1; 20]), caps);
    let fetch = seedpipe_wire::fetch_metadata_from(caller, transports, Duration::from_secs(30));
    let (fetched, first, second) = tokio::join!(fetch, first_peer, second_peer);
    assert_eq!(fetched.unwrap(), bytes);
    assert_eq!(first, [0]);
    assert_eq!(second, [1, 2]);
}
