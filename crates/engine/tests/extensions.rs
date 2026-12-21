//! CORE-8: the BEP 10 session after metadata. Peers get our extended handshake,
//! the info dictionary over ut_metadata (BEP 9) and PEX both ways (BEP 11), all
//! of it off for a private torrent (BEP 27).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::{net::SocketAddr, time::Duration};

use seedpipe_engine::{AddOptions, Engine, EngineConfig, FileReader, Link, Meta, TorrentHandle};
use seedpipe_types::FileIdx;
use seedpipe_wire::{
    Capabilities, Control, ExtendedHello, FastMessage, Frame, Handshake, Id20, Message,
    PeerConnection, PeerReader, PeerWriter, Role,
    extended::{
        ExtendedMessage, PeerExtendedMessageIds,
        ut_metadata::{UtMetadata, UtMetadataData},
        ut_pex::UtPex,
    },
};
use support::{Fixture, sha1};
use tokio::{
    io::{AsyncReadExt, ReadHalf, WriteHalf},
    net::{TcpListener, TcpStream},
    time::timeout,
};

const CAPS: Capabilities = Capabilities {
    extended: true,
    fast: true,
    dht: false,
};

type Reader = PeerReader<ReadHalf<TcpStream>>;

/// What the engine's extended handshake said.
struct Hello {
    m: PeerExtendedMessageIds,
    metadata_size: Option<u32>,
    reqq: Option<u32>,
    v: Option<Vec<u8>>,
}

type Writer = PeerWriter<WriteHalf<TcpStream>>;

async fn engine() -> Engine {
    Engine::start(EngineConfig {
        dht: false,
        upnp: false,
        // The tests read handshakes off raw sockets.
        encryption: seedpipe_engine::Encryption::Off,
        hash_threads: Some(1),
        listen: Some(SocketAddr::from(([127, 0, 0, 1], 0))),
        pause_after: Duration::from_secs(600),
        // A route change on this machine (Wi-Fi, VPN, sleep) would drop our peers.
        watch_network: false,
        ..EngineConfig::default()
    })
    .await
}

/// Add `meta` with a configured (manual) source, which lets PEX name loopback
/// peers, and keep it awake with an open stream.
async fn add(eng: &Engine, meta: Meta) -> (TorrentHandle, FileReader) {
    let nobody = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let t = eng
        .add(
            meta,
            AddOptions {
                peers: vec![nobody.local_addr().unwrap()],
                ..AddOptions::default()
            },
        )
        .unwrap();
    let reader = t.open(FileIdx(0), 0).unwrap();
    (t, reader)
}

/// The same torrent with `private=1` in its info dictionary.
fn private(fx: &Fixture) -> Meta {
    let mut info = fx.meta_info.clone();
    info.pop();
    info.extend_from_slice(b"7:privatei1ee");
    let meta = Meta::from_info(Id20::new(sha1(&info)), &info, vec![]).unwrap();
    assert!(meta.private);
    meta
}

/// Dial the engine as peer `n`, offering both extensions and naming `port` as
/// ours. Returns the engine's extended handshake too.
async fn dial(eng: &Engine, info_hash: Id20, n: u8, port: u16) -> (Reader, Writer, Hello) {
    let sock = TcpStream::connect(("127.0.0.1", eng.peer_port()))
        .await
        .unwrap();
    let conn = PeerConnection::open(
        sock,
        &Handshake::new(info_hash, Id20::new([n; 20]), CAPS),
        Role::Outbound,
    )
    .await
    .unwrap();
    let (mut rd, mut wr) = conn.into_split();
    let mut out = Vec::new();
    ExtendedHello {
        metadata_size: Some(1),
        pex: true,
        port,
        reqq: 16,
        client: "test",
    }
    .encode(&mut out);
    wr.write(&out, &[]).await.unwrap();
    let hello = timeout(Duration::from_secs(5), async {
        loop {
            if let Frame::Control(Control::Base(Message::Extended(ExtendedMessage::Handshake(
                hello,
            )))) = rd.receive().await.unwrap()
            {
                return Hello {
                    m: hello.m,
                    metadata_size: hello.metadata_size,
                    reqq: hello.reqq,
                    v: hello.v.map(|v| v.as_ref().to_vec()),
                };
            }
        }
    })
    .await
    .expect("no extended handshake");
    wr.set_extensions(hello.m);
    (rd, wr, hello)
}

async fn send(wr: &mut Writer, message: &Message<'_>) {
    let mut out = Vec::new();
    wr.encode(message, &mut out).unwrap();
    wr.write(&out, &[]).await.unwrap();
}

/// Name `peers` to the engine over PEX, whatever its handshake offered.
async fn send_pex(wr: &mut Writer, peers: &[SocketAddr]) {
    let pex = UtPex::from_addrs(peers.iter().copied(), std::iter::empty());
    let mut out = Vec::new();
    wr.set_extensions(PeerExtendedMessageIds::my());
    wr.encode(
        &Message::Extended(ExtendedMessage::UtPex(pex.as_borrowed())),
        &mut out,
    )
    .unwrap();
    wr.write(&out, &[]).await.unwrap();
}

/// The peers in the next PEX message within `wait`, if one comes.
async fn next_pex(rd: &mut Reader, wait: Duration) -> Option<Vec<SocketAddr>> {
    timeout(wait, async {
        loop {
            if let Frame::Control(Control::Base(Message::Extended(ExtendedMessage::UtPex(pex)))) =
                rd.receive().await.unwrap()
            {
                return pex.added_peers().map(|p| p.addr).collect();
            }
        }
    })
    .await
    .ok()
}

/// Whether the engine dials `listener` within `wait` (and names our torrent).
async fn dialed(listener: &TcpListener, info_hash: Id20, wait: Duration) -> bool {
    let Ok(Ok((mut sock, _))) = timeout(wait, listener.accept()).await else {
        return false;
    };
    let mut hs = [0u8; 68];
    sock.read_exact(&mut hs).await.unwrap();
    hs[28..48] == info_hash.0
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn peers_get_metadata_and_pex_both_ways() {
    let fx = Fixture::new(16 * 1024, &[256 * 1024], 7);
    let eng = engine().await;
    let (_t, _reader) = add(&eng, fx.meta()).await;

    // Peer A listens on `a_port`; its handshake says so.
    let a_listen = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a_port = a_listen.local_addr().unwrap().port();
    let (mut a_rd, mut a_wr, hello) = dial(&eng, fx.info_hash, 1, a_port).await;
    assert!(hello.m.ut_metadata.is_some() && hello.m.ut_pex.is_some());
    assert_eq!(hello.metadata_size, Some(fx.meta_info.len() as u32));
    assert_eq!(hello.reqq, Some(32));
    assert!(hello.v.as_ref().is_some_and(|v| v.starts_with(b"seedpipe")));

    // BEP 9: the info dictionary, piece 0 (all of it), then a reject past its end.
    send(
        &mut a_wr,
        &Message::Extended(ExtendedMessage::UtMetadata(UtMetadata::Request(0))),
    )
    .await;
    send(
        &mut a_wr,
        &Message::Extended(ExtendedMessage::UtMetadata(UtMetadata::Request(1))),
    )
    .await;
    let (data, rejected) = timeout(Duration::from_secs(5), async {
        let mut data = None;
        loop {
            match a_rd.receive().await.unwrap() {
                Frame::Control(Control::Base(Message::Extended(ExtendedMessage::UtMetadata(
                    UtMetadata::Data(d),
                )))) => {
                    let mut bytes = vec![0; d.len()];
                    d.copy_to_slice(&mut bytes);
                    data = Some((d.piece(), bytes));
                }
                Frame::Control(Control::Base(Message::Extended(ExtendedMessage::UtMetadata(
                    UtMetadata::Reject(p),
                )))) => return (data, p),
                _ => {}
            }
        }
    })
    .await
    .expect("no metadata answers");
    assert_eq!(data, Some((0, fx.meta_info.clone())));
    assert_eq!(rejected, 1);

    // BEP 11 out: peer B is told about A, at the port A's handshake named.
    let (mut b_rd, _b_wr, _) = dial(&eng, fx.info_hash, 2, 0).await;
    let told = next_pex(&mut b_rd, Duration::from_secs(10)).await;
    assert_eq!(told, Some(vec![SocketAddr::from(([127, 0, 0, 1], a_port))]));

    // BEP 11 in: a peer A names is dialed.
    let named = TcpListener::bind("127.0.0.1:0").await.unwrap();
    send_pex(&mut a_wr, &[named.local_addr().unwrap()]).await;
    assert!(dialed(&named, fx.info_hash, Duration::from_secs(10)).await);
}

/// A peer that served a magnet's metadata goes on as the torrent's peer. It offered
/// PEX to the lookup, and gets it from the torrent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_peer_of_a_metadata_lookup_gets_pex() {
    let fx = Fixture::new(16 * 1024, &[256 * 1024], 9);
    let eng = engine().await;
    let a_listen = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let opts = AddOptions {
        peers: vec![a_listen.local_addr().unwrap()],
        ..AddOptions::default()
    };
    let magnet = Link::Magnet {
        info_hash: fx.info_hash,
        trackers: vec![],
    };
    let adding = tokio::spawn({
        let eng = eng.clone();
        async move { eng.add_link(&magnet, opts).await.unwrap() }
    });

    let (sock, _) = a_listen.accept().await.unwrap();
    let local = Handshake::new(fx.info_hash, Id20::new([1; 20]), CAPS);
    let conn = PeerConnection::open(sock, &local, Role::Inbound).await;
    let (mut a_rd, mut a_wr) = conn.unwrap().into_split();
    let mut out = Vec::new();
    ExtendedHello {
        metadata_size: Some(fx.meta_info.len() as u32),
        pex: true,
        port: 0,
        reqq: 16,
        client: "test",
    }
    .encode(&mut out);
    a_wr.write(&out, &[]).await.unwrap();
    a_wr.set_extensions(PeerExtendedMessageIds::my());
    loop {
        if let Frame::Control(Control::Base(Message::Extended(ExtendedMessage::UtMetadata(
            UtMetadata::Request(0),
        )))) = a_rd.receive().await.unwrap()
        {
            break;
        }
    }
    let info = &fx.meta_info[..];
    let data = UtMetadataData::from_bytes(0, info.len() as u32, info.into());
    let data = Message::Extended(ExtendedMessage::UtMetadata(UtMetadata::Data(data)));
    send(&mut a_wr, &data).await;
    let torrent = adding.await.unwrap();
    let _reader = torrent.open(FileIdx(0), 0).unwrap();

    let (_b_rd, _b_wr, _) = dial(&eng, fx.info_hash, 2, 6881).await;
    let told = next_pex(&mut a_rd, Duration::from_secs(10)).await;
    assert_eq!(told, Some(vec![SocketAddr::from(([127, 0, 0, 1], 6881))]));
}

/// BEP 27: no PEX for a private torrent, and PEX from its peers is not
/// followed. Its info dictionary is still served to connected peers (BEP 27
/// limits peer sources, not BEP 9).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_private_torrent_exchanges_no_peers() {
    let fx = Fixture::new(16 * 1024, &[256 * 1024], 8);
    let meta = private(&fx);
    let info_hash = meta.info_hash;
    let meta_len = meta.info_bytes.len();
    let eng = engine().await;
    let (_t, _reader) = add(&eng, meta).await;

    let a_listen = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a_port = a_listen.local_addr().unwrap().port();
    let (mut a_rd, mut a_wr, hello) = dial(&eng, info_hash, 1, a_port).await;
    assert_eq!(hello.m.ut_pex, None);
    assert!(hello.m.ut_metadata.is_some());
    assert_eq!(hello.metadata_size, Some(u32::try_from(meta_len).unwrap()));
    send(
        &mut a_wr,
        &Message::Extended(ExtendedMessage::UtMetadata(UtMetadata::Request(0))),
    )
    .await;
    assert_eq!(metadata_answer(&mut a_rd).await, Some((0, true)));

    let named = TcpListener::bind("127.0.0.1:0").await.unwrap();
    send_pex(&mut a_wr, &[named.local_addr().unwrap()]).await;
    let (mut b_rd, _b_wr, _) = dial(&eng, info_hash, 2, 0).await;
    assert_eq!(next_pex(&mut b_rd, Duration::from_secs(4)).await, None);
    assert!(!dialed(&named, info_hash, Duration::from_millis(500)).await);
}

/// Send an extended handshake whose bencoded dictionary is `dict`.
async fn send_hello(wr: &mut Writer, dict: &[u8]) {
    let mut out = u32::try_from(dict.len() + 2)
        .unwrap()
        .to_be_bytes()
        .to_vec();
    out.extend_from_slice(&[20, 0]);
    out.extend_from_slice(dict);
    wr.write(&out, &[]).await.unwrap();
}

/// The next ut_metadata answer within 5 s, as (piece, whether it was data).
async fn metadata_answer(rd: &mut Reader) -> Option<(u32, bool)> {
    timeout(Duration::from_secs(5), async {
        loop {
            match rd.receive().await.unwrap() {
                Frame::Control(Control::Base(Message::Extended(ExtendedMessage::UtMetadata(
                    UtMetadata::Data(d),
                )))) => return (d.piece(), true),
                Frame::Control(Control::Base(Message::Extended(ExtendedMessage::UtMetadata(
                    UtMetadata::Reject(p),
                )))) => return (p, false),
                _ => {}
            }
        }
    })
    .await
    .ok()
}

/// BEP 10: a later extended handshake changes only the keys it names, and an id
/// of 0 turns that extension off. A handshake that only updates `reqq` keeps the
/// peer's ut_metadata, and `ut_pex: 0` stops PEX to it (sent under id 0, it would
/// read as a new extended handshake).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn later_handshakes_change_only_what_they_name() {
    let fx = Fixture::new(16 * 1024, &[256 * 1024], 9);
    let eng = engine().await;
    let (_t, _reader) = add(&eng, fx.meta()).await;
    let a_listen = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a_port = a_listen.local_addr().unwrap().port();
    let (_a_rd, _a_wr, _) = dial(&eng, fx.info_hash, 1, a_port).await;

    let (mut b_rd, mut b_wr, _) = dial(&eng, fx.info_hash, 2, 0).await;
    send_hello(&mut b_wr, b"d4:reqqi8ee").await;
    send(
        &mut b_wr,
        &Message::Extended(ExtendedMessage::UtMetadata(UtMetadata::Request(0))),
    )
    .await;
    assert_eq!(metadata_answer(&mut b_rd).await, Some((0, true)));

    // Before the first PEX round (2 s after the first handshake).
    send_hello(&mut b_wr, b"d1:md6:ut_pexi0eee").await;
    let later = timeout(Duration::from_secs(5), async {
        loop {
            match b_rd.receive().await {
                Ok(Frame::Control(Control::Base(Message::Extended(e)))) => {
                    return Ok(format!("{e:?}"));
                }
                Ok(_) => {}
                Err(e) => return Err(e.to_string()),
            }
        }
    })
    .await;
    assert!(later.is_err(), "after ut_pex 0: {later:?}");
}

/// The `reqq` a peer's extended handshake announced sets the scheduler's request
/// depth for it, even when that handshake follows its have state (without it the
/// depth starts at 4). The critical overshoot past it is the scheduler's own
/// tuning, as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_peers_reqq_sets_its_request_depth() {
    let fx = Fixture::new(16 * 1024, &[1024 * 1024], 10);
    let eng = engine().await;
    let (t, _reader) = add(&eng, fx.meta()).await;
    let sock = TcpStream::connect(("127.0.0.1", eng.peer_port()))
        .await
        .unwrap();
    let conn = PeerConnection::open(
        sock,
        &Handshake::new(fx.info_hash, Id20::new([3; 20]), CAPS),
        Role::Outbound,
    )
    .await
    .unwrap();
    let (mut rd, mut wr) = conn.into_split();
    let mut out = Vec::new();
    wr.encode_fast(FastMessage::HaveAll, &mut out).unwrap();
    wr.encode(&Message::Unchoke, &mut out).unwrap();
    wr.write(&out, &[]).await.unwrap();
    out.clear();
    ExtendedHello {
        reqq: 2,
        client: "test",
        ..ExtendedHello::default()
    }
    .encode(&mut out);
    wr.write(&out, &[]).await.unwrap();
    let drain = tokio::spawn(async move { while rd.receive().await.is_ok() {} });

    let mut report = String::new();
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        report = t.debug_report().await.unwrap_or_default();
        if report.contains("KB/s d") {
            break;
        }
    }
    drain.abort();
    assert!(report.contains("KB/s d2 "), "{report}");
}

/// Bytes of `n` requests for a block of the first piece, which a peer we choke
/// gets a reject for each.
fn requests(n: usize) -> Vec<u8> {
    let mut one = vec![0, 0, 0, 13, 6];
    for word in [0u32, 0, 16 * 1024] {
        one.extend_from_slice(&word.to_be_bytes());
    }
    one.repeat(n)
}

/// A peer that asks without end and hardly reads the answers is dropped: they
/// would pile up in memory for as long as it goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_peer_that_asks_and_does_not_read_is_dropped() {
    let fx = Fixture::new(16 * 1024, &[256 * 1024], 9);
    let eng = engine().await;
    let (_t, _reader) = add(&eng, fx.meta()).await;
    let (mut rd, mut wr, _) = dial(&eng, fx.info_hash, 3, 6000).await;
    let batch = requests(1000);
    let mut sent = 0;
    let dropped = timeout(Duration::from_secs(20), async {
        // One answer read for every thousand requests: no write of the engine
        // ever times out.
        while wr.write(&batch, &[]).await.is_ok() && rd.receive().await.is_ok() {
            sent += 1000;
        }
    })
    .await;
    assert!(dropped.is_ok(), "still connected after {sent} requests");
    eng.shutdown().await;
}

/// A peer may ask for far more than the 32 blocks we queue, and before we
/// unchoke it: it gets a reject for each (BEP 6) and stays connected.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_peer_that_asks_too_much_and_reads_gets_every_reject() {
    let fx = Fixture::new(16 * 1024, &[256 * 1024], 9);
    let eng = engine().await;
    let (_t, _reader) = add(&eng, fx.meta()).await;
    let (mut rd, mut wr, _) = dial(&eng, fx.info_hash, 3, 6000).await;
    for _ in 0..20 {
        wr.write(&requests(1000), &[]).await.unwrap();
        let mut rejects = 0;
        timeout(Duration::from_secs(10), async {
            while rejects < 1000 {
                if let Frame::Control(Control::Fast(FastMessage::Reject { .. })) =
                    rd.receive().await.unwrap()
                {
                    rejects += 1;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{rejects} rejects for 1000 requests"));
    }
    eng.shutdown().await;
}
