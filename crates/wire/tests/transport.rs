#![allow(clippy::unwrap_used)]

use seedpipe_wire::{
    Capabilities, Dialer, Handshake, Id20, Role, TcpTransport, UtpTransport, handshake,
};
use std::{net::SocketAddr, sync::Arc};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn loopback() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 0))
}

#[tokio::test]
async fn tcp_loopback_handshake() {
    let listener = tokio::net::TcpListener::bind(loopback()).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let dialer = Dialer::desktop(Arc::new(TcpTransport), None);
    let info = Id20::new([12; 20]);
    let local = Handshake::new(info, Id20::new([1; 20]), Capabilities::default());
    let remote = Handshake::new(info, Id20::new([2; 20]), Capabilities::default());
    let server = async {
        let (stream, _) = listener.accept().await.unwrap();
        handshake(stream, &remote, Role::Inbound).await.unwrap().1
    };
    let client = async {
        let stream = dialer.connect(addr).await.unwrap();
        handshake(stream, &local, Role::Outbound).await.unwrap().1
    };
    let (from_client, from_server) = tokio::join!(server, client);
    assert_eq!((from_client, from_server), (local, remote));
}

#[tokio::test]
async fn utp_serves_when_tcp_refuses() {
    let server = UtpTransport::bind(loopback()).await.unwrap();
    let source = Arc::new(UtpTransport::bind(loopback()).await.unwrap());
    let dialer = Dialer::desktop(Arc::new(TcpTransport), Some(source));
    let transfer = async {
        let mut peer = server.accept().await.unwrap().0;
        let mut bytes = [0; 4];
        peer.read_exact(&mut bytes).await.unwrap();
        bytes
    };
    let send = async {
        let mut peer = dialer.connect(server.local_addr()).await.unwrap();
        peer.write_all(b"seed").await.unwrap();
        peer.flush().await.unwrap();
    };
    let (received, ()) = tokio::join!(transfer, send);
    assert_eq!(&received, b"seed");
}

#[tokio::test(start_paused = true)]
async fn configured_limit_leaves_room_for_both_transports() {
    use seedpipe_wire::{ConnectFuture, Transport};
    use tokio::{
        sync::mpsc,
        task::JoinSet,
        time::{Duration, timeout},
    };

    struct PendingTransport(mpsc::UnboundedSender<()>);

    impl Transport for PendingTransport {
        fn connect(&self, _: SocketAddr) -> ConnectFuture<'_> {
            self.0.send(()).unwrap();
            Box::pin(std::future::pending())
        }
    }

    let (started, mut starts) = mpsc::unbounded_channel();
    let transport = Arc::new(PendingTransport(started));
    let dialer = Arc::new(Dialer::with_limit(transport.clone(), Some(transport), 40));
    let mut dials = JoinSet::new();
    for _ in 0..20 {
        let dialer = dialer.clone();
        dials.spawn(async move { dialer.connect(loopback()).await });
    }
    let all_started = timeout(Duration::from_secs(1), async {
        for _ in 0..40 {
            starts.recv().await.unwrap();
        }
    })
    .await;
    assert!(all_started.is_ok(), "all 20 TCP/uTP races should start");
}

#[tokio::test]
async fn inbound_connections_pass_through_their_transport() {
    use seedpipe_wire::{BoxConn, ConnectFuture, Transport, TransportKind};

    /// Sends its tag on every inbound connection it wraps.
    struct Tagging(&'static [u8]);

    impl Transport for Tagging {
        fn connect(&self, _: SocketAddr) -> ConnectFuture<'_> {
            Box::pin(async { Err(std::io::ErrorKind::Unsupported.into()) })
        }

        fn wrap_inbound(&self, mut connection: BoxConn) -> ConnectFuture<'_> {
            Box::pin(async move {
                connection.write_all(self.0).await?;
                Ok(connection)
            })
        }
    }

    async fn tag(dialer: &Dialer, kind: TransportKind) -> [u8; 3] {
        let (local, mut remote) = tokio::io::duplex(64);
        let _conn = dialer.wrap_inbound(kind, Box::new(local)).await.unwrap();
        let mut tag = [0; 3];
        remote.read_exact(&mut tag).await.unwrap();
        tag
    }

    let both = Dialer::desktop(Arc::new(Tagging(b"tcp")), Some(Arc::new(Tagging(b"utp"))));
    assert_eq!(&tag(&both, TransportKind::Tcp).await, b"tcp");
    assert_eq!(&tag(&both, TransportKind::Utp).await, b"utp");
    let tcp_only = Dialer::desktop(Arc::new(Tagging(b"tcp")), None);
    assert_eq!(&tag(&tcp_only, TransportKind::Utp).await, b"tcp");
}

#[tokio::test]
async fn supervisor_accepts_tcp_and_utp_on_the_same_port() {
    use seedpipe_wire::{SocketSupervisor, Transport, TransportKind};
    use tokio::time::{Duration, timeout};

    let mut supervisor = SocketSupervisor::bind(loopback()).await.unwrap();
    let addr = supervisor.local_addr();
    let tcp = TcpTransport.connect(addr);
    let remote = UtpTransport::bind(loopback()).await.unwrap();
    let utp = remote.connect(addr);
    let accept = async {
        let mut received = vec![
            supervisor.accept().await.unwrap().kind,
            supervisor.accept().await.unwrap().kind,
        ];
        received.sort_unstable();
        received
    };
    let (tcp, utp, received) = timeout(Duration::from_secs(2), async {
        tokio::join!(tcp, utp, accept)
    })
    .await
    .unwrap();
    assert!(tcp.is_ok());
    assert!(utp.is_ok());
    assert_eq!(received, [TransportKind::Tcp, TransportKind::Utp]);
}

/// `Require` never falls back to plaintext, in builds with or without the `mse`
/// feature: a peer that only speaks plaintext is refused both ways.
#[tokio::test]
async fn required_encryption_never_falls_back_to_plaintext() {
    use seedpipe_wire::{BoxConn, Encryption, accept_encrypted};
    let listener = tokio::net::TcpListener::bind(loopback()).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let dialer = Dialer::desktop(Arc::new(TcpTransport), None).with_encryption(Encryption::Require);
    let plain_peer = tokio::spawn(async move {
        // Accept and hang up: a peer that does not answer MSE.
        while let Ok((stream, _)) = listener.accept().await {
            drop(stream);
        }
    });
    let local = Handshake::new(
        Id20::new([3; 20]),
        Id20::new([1; 20]),
        Capabilities::default(),
    );
    let opened = dialer.open_peer(addr, &local, seedpipe_wire::Patience::Full, &|_| {});
    assert!(opened.await.is_err());
    plain_peer.abort();

    let (mut theirs, ours) = tokio::io::duplex(256);
    theirs.write_all(b"\x13BitTorrent protocol").await.unwrap();
    let accepted = accept_encrypted(Box::new(ours) as BoxConn, Encryption::Require, Vec::new).await;
    assert!(accepted.is_err());
}

/// Never answers: a stale address.
struct Silent;

impl seedpipe_wire::Transport for Silent {
    fn connect(&self, _: SocketAddr) -> seedpipe_wire::ConnectFuture<'_> {
        Box::pin(std::future::pending())
    }
}

/// Refuses at once: a closed port.
struct Refusing;

impl seedpipe_wire::Transport for Refusing {
    fn connect(&self, _: SocketAddr) -> seedpipe_wire::ConnectFuture<'_> {
        Box::pin(std::future::ready(Err(std::io::Error::from(
            std::io::ErrorKind::ConnectionRefused,
        ))))
    }
}

/// How long `dialer` takes to give up on an address with `patience`, on the paused clock.
async fn gives_up_after(dialer: &Dialer, patience: seedpipe_wire::Patience) -> std::time::Duration {
    let start = tokio::time::Instant::now();
    let error = dialer
        .connect_with(loopback(), patience)
        .await
        .err()
        .unwrap();
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    start.elapsed()
}

#[tokio::test(start_paused = true)]
async fn a_probe_gives_up_on_a_silent_address_sooner_than_a_full_dial() {
    use seedpipe_wire::Patience;
    use std::time::Duration;
    let dialer = Dialer::tv(Arc::new(Silent), Some(Arc::new(Silent)));
    // uTP starts 300 ms after TCP, so it times out last.
    let probe = gives_up_after(&dialer, Patience::Probe).await;
    assert!(
        (Duration::from_millis(1800)..Duration::from_millis(1810)).contains(&probe),
        "{probe:?}"
    );
    let full = gives_up_after(&dialer, Patience::Full).await;
    assert!(
        (Duration::from_secs(4)..Duration::from_millis(4010)).contains(&full),
        "{full:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_refused_tcp_waits_only_for_utp_s_single_syn() {
    use seedpipe_wire::Patience;
    use std::time::Duration;
    let dialer = Dialer::tv(Arc::new(Refusing), Some(Arc::new(Silent)));
    // TCP fails at once; uTP was started at once in its place and gets 2 s.
    let full = gives_up_after(&dialer, Patience::Full).await;
    assert!(
        (Duration::from_secs(2)..Duration::from_millis(2010)).contains(&full),
        "{full:?}"
    );
    let probe = gives_up_after(&dialer, Patience::Probe).await;
    assert!(
        (Duration::from_millis(1500)..Duration::from_millis(1510)).contains(&probe),
        "{probe:?}"
    );
}

/// The outbound BitTorrent handshake travels inside the MSE exchange: the peer
/// has all of it before it sends anything that depends on it.
#[cfg(feature = "mse")]
#[tokio::test]
async fn an_encrypted_dial_sends_its_handshake_inside_the_exchange() {
    use seedpipe_wire::{DialStep, Encryption, Patience, PeerConnection, mse};
    let listener = tokio::net::TcpListener::bind(loopback()).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let info = Id20::new([5; 20]);
    let local = Handshake::new(info, Id20::new([1; 20]), Capabilities::default());
    let remote = Handshake::new(info, Id20::new([2; 20]), Capabilities::default());
    let peer = tokio::spawn(async move {
        let (mut io, _) = listener.accept().await.unwrap();
        let mut first = vec![0; 20];
        io.read_exact(&mut first).await.unwrap();
        let (mut io, _) = mse::respond(io, first, |_| Some(info), false)
            .await
            .unwrap();
        // Already here: the dialing task has not run since, so nothing it sends
        // after the exchange could be.
        let mut got = [0; 68];
        let read = futures::FutureExt::now_or_never(io.read(&mut got));
        assert_eq!(read.expect("in the initial payload").unwrap(), got.len());
        assert_eq!(got, local.encode());
        io.write_all(&remote.encode()).await.unwrap();
        io.flush().await.unwrap();
        // Our handshake is not sent a second time.
        assert_eq!(io.read(&mut got).await.unwrap(), 0);
    });
    let steps = std::sync::Mutex::new(Vec::new());
    let dialer = Dialer::desktop(Arc::new(TcpTransport), None).with_encryption(Encryption::Require);
    let step = |step| steps.lock().unwrap().push(step);
    let opened: PeerConnection<_> = dialer
        .open_peer(addr, &local, Patience::Full, &step)
        .await
        .unwrap();
    assert_eq!(opened.remote(), remote);
    drop(opened);
    peer.await.unwrap();
    assert_eq!(
        steps.into_inner().unwrap(),
        [DialStep::Connected, DialStep::Encrypted]
    );
}

/// A UDP relay in front of `target` that drops the first `drop` packets from
/// the dialler (its SYNs on a lossy link). Returns the relay's address.
async fn lossy_relay(target: SocketAddr, mut drop: usize) -> SocketAddr {
    let relay = tokio::net::UdpSocket::bind(loopback()).await.unwrap();
    let addr = relay.local_addr().unwrap();
    tokio::spawn(async move {
        let mut dialler = None;
        let mut buf = vec![0; 65536];
        while let Ok((len, from)) = relay.recv_from(&mut buf).await {
            if from == target {
                if let Some(to) = dialler {
                    let _ = relay.send_to(&buf[..len], to).await;
                }
            } else if drop > 0 {
                drop -= 1;
            } else {
                dialler = Some(from);
                let _ = relay.send_to(&buf[..len], target).await;
            }
        }
    });
    addr
}

#[tokio::test]
async fn a_long_dial_resends_a_lost_utp_syn() {
    use seedpipe_wire::Patience;
    let server = Arc::new(UtpTransport::bind(loopback()).await.unwrap());
    let source = Arc::new(UtpTransport::bind(loopback()).await.unwrap());
    // Nothing listens on TCP there: the race is uTP's alone.
    let dialer = Dialer::desktop(Arc::new(TcpTransport), Some(source));
    let listener = server.clone();
    tokio::spawn(async move { while listener.accept().await.is_ok() {} });

    // One SYN, lost: a full dial gives up.
    let relay = lossy_relay(server.local_addr(), 1).await;
    let full = dialer.connect_with(relay, Patience::Full).await;
    assert_eq!(full.err().unwrap().kind(), std::io::ErrorKind::TimedOut);

    let relay = lossy_relay(server.local_addr(), 1).await;
    let start = std::time::Instant::now();
    dialer.connect_with(relay, Patience::Long).await.unwrap();
    assert!(start.elapsed() < std::time::Duration::from_secs(2));
}

#[tokio::test(start_paused = true)]
async fn a_long_dial_waits_as_long_as_tcp_on_both_transports() {
    use seedpipe_wire::Patience;
    use std::time::Duration;
    let dialer = Dialer::tv(Arc::new(Refusing), Some(Arc::new(Silent)));
    let long = gives_up_after(&dialer, Patience::Long).await;
    assert!(
        (Duration::from_secs(4)..Duration::from_millis(4010)).contains(&long),
        "{long:?}"
    );
}

/// A peer that takes only plaintext: it hangs up on an MSE exchange and
/// answers a plaintext handshake. Returns its address and the first bytes of
/// every connection it took.
#[cfg(feature = "mse")]
async fn plaintext_only_peer(
    remote: Handshake,
) -> (SocketAddr, Arc<std::sync::Mutex<Vec<Vec<u8>>>>) {
    plaintext_peer(remote, false).await
}

/// [`plaintext_only_peer`], or with `hang` one that never answers an MSE
/// exchange and keeps the connection open, as a slow or lossy link would.
#[cfg(feature = "mse")]
async fn plaintext_peer(
    remote: Handshake,
    hang: bool,
) -> (SocketAddr, Arc<std::sync::Mutex<Vec<Vec<u8>>>>) {
    let listener = tokio::net::TcpListener::bind(loopback()).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut io, _)) = listener.accept().await {
            let mut first = vec![0; 20];
            if io.read_exact(&mut first).await.is_err() {
                continue;
            }
            log.lock().unwrap().push(first.clone());
            if first != b"\x13BitTorrent protocol" {
                if hang {
                    tokio::spawn(async move {
                        let mut sink = [0; 64];
                        while io.read(&mut sink).await.is_ok_and(|n| n > 0) {}
                    });
                }
                continue;
            }
            let mut rest = [0; 48];
            io.read_exact(&mut rest).await.unwrap();
            io.write_all(&remote.encode()).await.unwrap();
            tokio::spawn(async move {
                let mut sink = [0; 64];
                while io.read(&mut sink).await.is_ok_and(|n| n > 0) {}
            });
        }
    });
    (addr, seen)
}

/// With `Prefer`, a peer that took only plaintext is redialled in plaintext
/// at once, without the MSE attempt it refused; `Require` still never dials
/// it in plaintext.
#[cfg(feature = "mse")]
#[tokio::test]
async fn a_plaintext_only_peer_is_redialled_without_the_mse_attempt() {
    use seedpipe_wire::{Encryption, Patience, Route};
    let info = Id20::new([6; 20]);
    let local = Handshake::new(info, Id20::new([1; 20]), Capabilities::default());
    let remote = Handshake::new(info, Id20::new([2; 20]), Capabilities::default());
    let (addr, seen) = plaintext_only_peer(remote).await;
    let plain = |seen: &[Vec<u8>]| {
        seen.iter()
            .map(|first| first == b"\x13BitTorrent protocol")
            .collect::<Vec<_>>()
    };
    let dialer = Dialer::desktop(Arc::new(TcpTransport), None).with_encryption(Encryption::Prefer);

    let opened = dialer.open_peer_via(addr, &local, Patience::Full, Route::default(), &|_| {});
    let (peer, route) = opened.await.unwrap();
    assert_eq!(peer.remote(), remote);
    assert_eq!(route, Route::new(true, false));
    assert_eq!(
        plain(&seen.lock().unwrap()),
        [false, true],
        "MSE, then plaintext"
    );

    let opened = dialer.open_peer_via(addr, &local, Patience::Full, route, &|_| {});
    let (_, again) = opened.await.unwrap();
    assert_eq!(again, route);
    assert_eq!(
        plain(&seen.lock().unwrap()),
        [false, true, true],
        "straight to plaintext"
    );

    let required =
        Dialer::desktop(Arc::new(TcpTransport), None).with_encryption(Encryption::Require);
    let opened = required.open_peer_via(addr, &local, Patience::Full, route, &|_| {});
    assert!(opened.await.is_err());
    assert_eq!(plain(&seen.lock().unwrap()), [false, true, true, false]);
}

/// With `Prefer`, an MSE exchange that timed out teaches nothing: the
/// plaintext redial connects, but the next dial tries MSE again.
#[cfg(feature = "mse")]
#[tokio::test]
async fn a_timed_out_exchange_does_not_mark_the_peer_plaintext_only() {
    use seedpipe_wire::{Encryption, Patience, Route};
    let info = Id20::new([7; 20]);
    let local = Handshake::new(info, Id20::new([1; 20]), Capabilities::default());
    let remote = Handshake::new(info, Id20::new([2; 20]), Capabilities::default());
    let (addr, seen) = plaintext_peer(remote, true).await;
    let dialer = Dialer::desktop(Arc::new(TcpTransport), None).with_encryption(Encryption::Prefer);
    let opened = dialer.open_peer_via(addr, &local, Patience::Full, Route::default(), &|_| {});
    let (peer, route) = opened.await.unwrap();
    assert_eq!(peer.remote(), remote);
    assert_eq!(seen.lock().unwrap().len(), 2, "MSE, then plaintext");
    assert_eq!(route, Route::default());
}

/// Answers at once with a peer that completes the handshake as its `Handshake`.
struct Handshaking(Handshake);

impl seedpipe_wire::Transport for Handshaking {
    fn connect(&self, _: SocketAddr) -> seedpipe_wire::ConnectFuture<'_> {
        let remote = self.0;
        Box::pin(async move {
            let (ours, theirs) = tokio::io::duplex(1024);
            tokio::spawn(async move {
                if let Ok((io, _)) = handshake(theirs, &remote, Role::Inbound).await {
                    std::future::pending::<()>().await;
                    drop(io);
                }
            });
            Ok(Box::new(ours) as seedpipe_wire::BoxConn)
        })
    }
}

/// A peer is learned as uTP-only when TCP failed, not when uTP merely won
/// the race (TCP's SYN lost on the way); once learned, a dial that uTP wins
/// again keeps it.
#[tokio::test(start_paused = true)]
async fn utp_is_learned_only_when_tcp_failed() {
    use seedpipe_wire::{Patience, Route};
    let info = Id20::new([8; 20]);
    let local = Handshake::new(info, Id20::new([1; 20]), Capabilities::default());
    let remote = Handshake::new(info, Id20::new([2; 20]), Capabilities::default());
    let addr = SocketAddr::from(([127, 0, 0, 1], 6881));
    let utp = || Some(Arc::new(Handshaking(remote)) as Arc<dyn seedpipe_wire::Transport>);
    let lost_syn = Dialer::tv(Arc::new(Silent), utp());
    let refused = Dialer::tv(Arc::new(Refusing), utp());

    let dial = lost_syn.open_peer_via(addr, &local, Patience::Full, Route::default(), &|_| {});
    assert_eq!(dial.await.unwrap().1, Route::default(), "TCP still waiting");
    let dial = refused.open_peer_via(addr, &local, Patience::Full, Route::default(), &|_| {});
    let route = dial.await.unwrap().1;
    assert_eq!(route, Route::new(false, true), "TCP refused");
    let dial = lost_syn.open_peer_via(addr, &local, Patience::Full, route, &|_| {});
    assert_eq!(dial.await.unwrap().1, route, "uTP first, and it won");
}
