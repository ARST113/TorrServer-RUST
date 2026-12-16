//! Loopback fake seeders built on our own `wire` (DESIGN §13.4), and torrent builders.
#![allow(dead_code, clippy::unwrap_used)]

use std::{net::SocketAddr, sync::Arc};

use librqbit_sha1_wrapper::{ISha1, Sha1};
use seedpipe_engine::Meta;
use seedpipe_wire::{
    Capabilities, Control, FastMessage, Frame, Handshake, Id20, Message, PeerConnection, Role,
};
use tokio::net::TcpListener;

/// Append `metric<TAB>value` to the file named by `SEEDPIPE_BENCH_OUT`, if set,
/// for the nightly perf gate (`.github/scripts/perf-gate.py`). Every metric is
/// a cost: larger is worse.
pub fn bench_record(metric: &str, value: u64) {
    use std::io::Write as _;
    if let Some(path) = std::env::var_os("SEEDPIPE_BENCH_OUT") {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(file, "{metric}\t{value}").unwrap();
    }
}

pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h = Sha1::new();
    h.update(data);
    h.finish()
}

pub fn pattern(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

/// `len` bytes of a Matroska file whose header says it plays for `duration_ms`
/// (EBML header, then a Segment whose first child is Info > Duration, an 8-byte
/// float of 1 ms ticks), then noise.
pub fn matroska(len: usize, duration_ms: f64, seed: u64) -> Vec<u8> {
    fn el(id: &[u8], body: &[u8]) -> Vec<u8> {
        let mut v = id.to_vec();
        v.push(0x01);
        v.extend_from_slice(&(body.len() as u64).to_be_bytes()[1..]);
        v.extend_from_slice(body);
        v
    }
    let mut file = el(&[0x1A, 0x45, 0xDF, 0xA3], &el(&[0x42, 0x82], b"matroska"));
    // The Segment (8-byte size) runs to the end of the file.
    let segment = (len - file.len() - 12) as u64;
    file.extend_from_slice(&[0x18, 0x53, 0x80, 0x67, 0x01]);
    file.extend_from_slice(&segment.to_be_bytes()[1..]);
    file.extend(el(
        &[0x15, 0x49, 0xA9, 0x66],
        &el(&[0x44, 0x89], &duration_ms.to_be_bytes()),
    ));
    file.extend(pattern(len - file.len(), seed));
    file
}

/// A torrent: its metadata and full content.
pub struct Fixture {
    pub meta_info: Vec<u8>,
    pub info_hash: Id20,
    pub data: Arc<Vec<u8>>,
    pub piece_len: u32,
    pub files: Vec<u64>,
}

impl Fixture {
    pub fn new(piece_len: u32, files: &[u64], seed: u64) -> Self {
        let named: Vec<(String, u64)> = files
            .iter()
            .enumerate()
            .map(|(i, &l)| (format!("f{i}.bin"), l))
            .collect();
        Self::named(piece_len, &named, seed)
    }

    /// A torrent whose files have the given names (a single file if one).
    pub fn named(piece_len: u32, named: &[(String, u64)], seed: u64) -> Self {
        let total: u64 = named.iter().map(|(_, l)| *l).sum();
        Self::with_data(piece_len, named, pattern(total as usize, seed))
    }

    /// A torrent with the given content (`data.len()` = the sum of the file lengths).
    pub fn with_data(piece_len: u32, named: &[(String, u64)], data: Vec<u8>) -> Self {
        let files: Vec<u64> = named.iter().map(|(_, l)| *l).collect();
        let files = &files[..];
        assert_eq!(files.iter().sum::<u64>(), data.len() as u64);
        let mut pieces = Vec::new();
        for chunk in data.chunks(piece_len as usize) {
            pieces.extend_from_slice(&sha1(chunk));
        }
        let mut info = Vec::new();
        info.push(b'd');
        if files.len() == 1 {
            info.extend_from_slice(format!("6:lengthi{}e", files[0]).as_bytes());
        } else {
            info.extend_from_slice(b"5:filesl");
            for (name, len) in named {
                info.extend_from_slice(
                    format!("d6:lengthi{len}e4:pathl{}:{name}ee", name.len()).as_bytes(),
                );
            }
            info.push(b'e');
        }
        info.extend_from_slice(b"4:name7:fixture");
        info.extend_from_slice(format!("12:piece lengthi{piece_len}e").as_bytes());
        info.extend_from_slice(format!("6:pieces{}:", pieces.len()).as_bytes());
        info.extend_from_slice(&pieces);
        info.push(b'e');
        Self {
            info_hash: Id20::new(sha1(&info)),
            meta_info: info,
            data: Arc::new(data),
            piece_len,
            files: files.to_vec(),
        }
    }

    pub fn meta(&self) -> Meta {
        Meta::from_info(self.info_hash, &self.meta_info, vec![]).unwrap()
    }

    /// Torrent offset of byte 0 of file `f`.
    pub fn file_offset(&self, f: usize) -> u64 {
        self.files[..f].iter().sum()
    }
}

/// How a fake seeder misbehaves.
#[derive(Clone, Copy, Debug, Default)]
pub struct Faults {
    /// Flip a byte in every block of this piece.
    pub corrupt_piece: Option<u32>,
    /// Hang up after serving this many blocks on a connection.
    pub drop_after: Option<u32>,
    /// Never unchoke: a peer that holds everything and serves nothing.
    pub never_unchoke: bool,
    /// Flip a byte in each block of this piece the first time it is served
    /// (by any connection to this seeder), then serve it correctly.
    pub corrupt_once: Option<u32>,
    /// Accept only MSE/PE-encrypted connections (with the `mse` feature).
    pub encrypted: bool,
    /// Serve at most this many payload bytes per second on each connection.
    pub rate_bps: Option<u64>,
}

/// Start a seeder that has every piece, unchokes on Interested and serves requests.
pub async fn seeder(fx: &Fixture, faults: Faults) -> SocketAddr {
    seeder_gated(fx, faults, None, None).await
}

/// A [`seeder`] that answers nobody until `open` is notified: dials to it
/// connect (the kernel queues them) but their handshakes wait.
#[allow(dead_code)]
pub async fn late_seeder(fx: &Fixture) -> (SocketAddr, Arc<tokio::sync::Notify>) {
    let open = Arc::new(tokio::sync::Notify::new());
    let addr = seeder_gated(fx, Faults::default(), Some(open.clone()), None).await;
    (addr, open)
}

/// Connect normally but hold back payload until the test releases the gate.
#[allow(dead_code)]
pub async fn paused_seeder(fx: &Fixture) -> (SocketAddr, tokio::sync::watch::Sender<bool>) {
    let (open, gate) = tokio::sync::watch::channel(false);
    let addr = seeder_gated(fx, Faults::default(), None, Some(gate)).await;
    (addr, open)
}

async fn seeder_gated(
    fx: &Fixture,
    faults: Faults,
    gate: Option<Arc<tokio::sync::Notify>>,
    payload_gate: Option<tokio::sync::watch::Receiver<bool>>,
) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let data = fx.data.clone();
    let ih = fx.info_hash;
    let piece_len = fx.piece_len as u64;
    let info = Arc::new(fx.meta_info.clone());
    // Blocks (by offset) of `corrupt_once` already served corrupt.
    let spoiled = Arc::new(std::sync::Mutex::new(
        std::collections::HashSet::<u32>::new(),
    ));
    tokio::spawn(async move {
        if let Some(gate) = gate {
            gate.notified().await;
        }
        let mut n = 0u8;
        loop {
            let Ok((sock, _)) = listener.accept().await else {
                return;
            };
            let _ = sock.set_nodelay(true);
            n = n.wrapping_add(1);
            let mut id = [7u8; 20];
            id[0] = n;
            id[1] = addr.port() as u8;
            id[2] = (addr.port() >> 8) as u8;
            let local = Handshake::new(
                ih,
                Id20::new(id),
                Capabilities {
                    extended: true,
                    fast: true,
                    dht: false,
                },
            );
            let data = data.clone();
            let info = info.clone();
            let spoiled = spoiled.clone();
            let mut payload_gate = payload_gate.clone();
            tokio::spawn(async move {
                let sock: seedpipe_wire::BoxConn = if faults.encrypted {
                    let policy = seedpipe_wire::Encryption::Require;
                    match seedpipe_wire::accept_encrypted(Box::new(sock), policy, || vec![ih]).await
                    {
                        Ok((io, _)) => io,
                        Err(_) => return,
                    }
                } else {
                    Box::new(sock)
                };
                let Ok(mut peer) = PeerConnection::open(sock, &local, Role::Inbound).await else {
                    return;
                };
                if peer.capabilities().fast {
                    let _ = peer.send_fast(FastMessage::HaveAll).await;
                } else {
                    let pieces = (data.len() as u64).div_ceil(piece_len) as usize;
                    let mut bits = vec![0u8; pieces.div_ceil(8)];
                    for i in 0..pieces {
                        bits[i / 8] |= 0x80 >> (i % 8);
                    }
                    let _ = peer
                        .send(&Message::Bitfield(librqbit_bencode::ByteBuf(&bits)))
                        .await;
                }
                let mut block = Vec::new();
                let mut served = 0u32;
                // Rate limit: payload sent so far, since the first request.
                let mut paced: Option<(tokio::time::Instant, u64)> = None;
                loop {
                    if faults.drop_after.is_some_and(|n| served >= n) {
                        return;
                    }
                    let req = match peer.receive().await {
                        Ok(Frame::Control(Control::Base(Message::Interested))) => {
                            if !faults.never_unchoke && peer.send(&Message::Unchoke).await.is_err()
                            {
                                return;
                            }
                            continue;
                        }
                        Ok(Frame::Control(Control::Base(Message::Request(r)))) => r,
                        Ok(Frame::Control(Control::Base(Message::Extended(e)))) => {
                            use seedpipe_wire::extended::{
                                ExtendedMessage,
                                handshake::ExtendedHandshake,
                                ut_metadata::{UtMetadata, UtMetadataData},
                            };
                            let reply = match e {
                                ExtendedMessage::Handshake(_) => {
                                    let mut hello = ExtendedHandshake::new();
                                    hello.metadata_size = Some(info.len() as u32);
                                    Message::Extended(ExtendedMessage::Handshake(hello))
                                }
                                ExtendedMessage::UtMetadata(UtMetadata::Request(piece)) => {
                                    let start = piece as usize * 16384;
                                    let end = (start + 16384).min(info.len());
                                    if start >= end {
                                        continue;
                                    }
                                    Message::Extended(ExtendedMessage::UtMetadata(
                                        UtMetadata::Data(UtMetadataData::from_bytes(
                                            piece,
                                            info.len() as u32,
                                            (&info[start..end]).into(),
                                        )),
                                    ))
                                }
                                _ => continue,
                            };
                            if peer.send(&reply).await.is_err() {
                                return;
                            }
                            continue;
                        }
                        Ok(Frame::Piece(_)) => return,
                        Ok(_) => continue,
                        Err(_) => return,
                    };
                    if let Some(mut gate) = payload_gate.take()
                        && gate.wait_for(|open| *open).await.is_err()
                    {
                        return;
                    }
                    let start = req.index as u64 * piece_len + req.begin as u64;
                    let end = start + req.length as u64;
                    if end > data.len() as u64 {
                        return;
                    }
                    block.clear();
                    block.extend_from_slice(&data[start as usize..end as usize]);
                    if faults.corrupt_piece == Some(req.index)
                        || (faults.corrupt_once == Some(req.index)
                            && spoiled.lock().unwrap().insert(req.begin))
                    {
                        block[0] ^= 0xFF;
                    }
                    if let Some(rate) = faults.rate_bps {
                        let (since, bytes) =
                            paced.get_or_insert_with(|| (tokio::time::Instant::now(), 0));
                        *bytes += block.len() as u64;
                        let due = *since
                            + std::time::Duration::from_secs_f64(*bytes as f64 / rate as f64);
                        tokio::time::sleep_until(due).await;
                    }
                    if peer.send_piece(req.index, req.begin, &block).await.is_err() {
                        return;
                    }
                    served += 1;
                }
            });
        }
    });
    addr
}

/// A seeder that answers its first request with a Piece header and half the
/// payload, then stalls (keeps the connection open, sends nothing more). Returns
/// its address and a flag set once that request arrived.
pub async fn stalling_seeder(fx: &Fixture) -> (SocketAddr, Arc<std::sync::atomic::AtomicBool>) {
    use std::sync::atomic::{AtomicBool, Ordering};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let data = fx.data.clone();
    let ih = fx.info_hash;
    let piece_len = fx.piece_len as u64;
    let hit = Arc::new(AtomicBool::new(false));
    let flag = hit.clone();
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = listener.accept().await else {
                return;
            };
            let _ = sock.set_nodelay(true);
            let local = Handshake::new(
                ih,
                Id20::new([9u8; 20]),
                Capabilities {
                    extended: false,
                    fast: true,
                    dht: false,
                },
            );
            let data = data.clone();
            let flag = flag.clone();
            tokio::spawn(async move {
                let Ok(mut peer) = PeerConnection::open(sock, &local, Role::Inbound).await else {
                    return;
                };
                if peer.send_fast(FastMessage::HaveAll).await.is_err()
                    || peer.send(&Message::Unchoke).await.is_err()
                {
                    return;
                }
                let req = loop {
                    match peer.receive().await {
                        Ok(Frame::Control(Control::Base(Message::Request(r)))) => break r,
                        Ok(_) => continue,
                        Err(_) => return,
                    }
                };
                flag.store(true, Ordering::Release);
                let (mut rd, mut wr) = peer.into_split();
                let start = (req.index as u64 * piece_len + req.begin as u64) as usize;
                let len = req.length as usize;
                let mut head = Vec::new();
                wr.encode_piece_header(req.index, req.begin, len, &mut head)
                    .unwrap();
                let half = &data[start..start + len / 2];
                if wr.write(&head, &[half]).await.is_err() {
                    return;
                }
                // Stall: drain whatever comes in, never finish the frame.
                while rd.receive().await.is_ok() {}
            });
        }
    });
    (addr, hit)
}

/// A seeder that advertises `reqq` in its BEP 10 handshake (sent before its
/// HaveAll), serves one request every 10 ms, and records the most requests it
/// ever had queued from us.
pub async fn queue_seeder(
    fx: &Fixture,
    reqq: u32,
) -> (SocketAddr, Arc<std::sync::atomic::AtomicUsize>) {
    use seedpipe_wire::extended::{ExtendedMessage, handshake::ExtendedHandshake};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let data = fx.data.clone();
    let ih = fx.info_hash;
    let piece_len = fx.piece_len as u64;
    let max = Arc::new(AtomicUsize::new(0));
    let most = max.clone();
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = listener.accept().await else {
                return;
            };
            let _ = sock.set_nodelay(true);
            let local = Handshake::new(
                ih,
                Id20::new([5u8; 20]),
                Capabilities {
                    extended: true,
                    fast: true,
                    dht: false,
                },
            );
            let data = data.clone();
            let most = most.clone();
            tokio::spawn(async move {
                let Ok(mut peer) = PeerConnection::open(sock, &local, Role::Inbound).await else {
                    return;
                };
                let mut hello = ExtendedHandshake::new();
                hello.reqq = Some(reqq);
                if peer
                    .send(&Message::Extended(ExtendedMessage::Handshake(hello)))
                    .await
                    .is_err()
                    || peer.send_fast(FastMessage::HaveAll).await.is_err()
                {
                    return;
                }
                let (mut rd, mut wr) = peer.into_split();
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                let queued = Arc::new(AtomicUsize::new(0));
                let counted = queued.clone();
                tokio::spawn(async move {
                    while let Ok(frame) = rd.receive().await {
                        match frame {
                            Frame::Control(Control::Base(Message::Interested)) => {
                                let _ = tx.send(None);
                            }
                            Frame::Control(Control::Base(Message::Request(r))) => {
                                let n = counted.fetch_add(1, Ordering::AcqRel) + 1;
                                most.fetch_max(n, Ordering::AcqRel);
                                let _ = tx.send(Some(r));
                            }
                            _ => {}
                        }
                    }
                });
                while let Some(next) = rx.recv().await {
                    let mut out = Vec::new();
                    let Some(r) = next else {
                        wr.encode(&Message::Unchoke, &mut out).unwrap();
                        if wr.write(&out, &[]).await.is_err() {
                            return;
                        }
                        continue;
                    };
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                    let start = (r.index as u64 * piece_len + r.begin as u64) as usize;
                    let block = &data[start..start + r.length as usize];
                    wr.encode_piece_header(r.index, r.begin, block.len(), &mut out)
                        .unwrap();
                    queued.fetch_sub(1, Ordering::AcqRel);
                    if wr.write(&out, &[block]).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    (addr, max)
}

/// A peer that holds nothing and wants everything: it sends HaveNone and
/// Interested, and tracks whether we unchoke it now.
pub async fn leecher(fx: &Fixture) -> (SocketAddr, Arc<std::sync::atomic::AtomicBool>) {
    use std::sync::atomic::{AtomicBool, Ordering};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ih = fx.info_hash;
    let unchoked = Arc::new(AtomicBool::new(false));
    let flag = unchoked.clone();
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = listener.accept().await else {
                return;
            };
            let mut id = [6u8; 20];
            id[0] = addr.port() as u8;
            id[1] = (addr.port() >> 8) as u8;
            let local = Handshake::new(
                ih,
                Id20::new(id),
                Capabilities {
                    extended: false,
                    fast: true,
                    dht: false,
                },
            );
            let flag = flag.clone();
            tokio::spawn(async move {
                let Ok(mut peer) = PeerConnection::open(sock, &local, Role::Inbound).await else {
                    return;
                };
                if peer.send_fast(FastMessage::HaveNone).await.is_err()
                    || peer.send(&Message::Interested).await.is_err()
                {
                    return;
                }
                while let Ok(frame) = peer.receive().await {
                    match frame {
                        Frame::Control(Control::Base(Message::Unchoke)) => {
                            flag.store(true, Ordering::Release);
                        }
                        Frame::Control(Control::Base(Message::Choke)) => {
                            flag.store(false, Ordering::Release);
                        }
                        _ => {}
                    }
                }
                flag.store(false, Ordering::Release);
            });
        }
    });
    (addr, unchoked)
}

/// A seeder that is also interested in us (as a peer still downloading would
/// be): it serves every request and tracks whether we unchoke it now.
pub async fn trader(fx: &Fixture) -> (SocketAddr, Arc<std::sync::atomic::AtomicBool>) {
    use std::sync::atomic::{AtomicBool, Ordering};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let data = fx.data.clone();
    let ih = fx.info_hash;
    let piece_len = fx.piece_len as u64;
    let unchoked = Arc::new(AtomicBool::new(false));
    let flag = unchoked.clone();
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = listener.accept().await else {
                return;
            };
            let local = Handshake::new(
                ih,
                Id20::new([4u8; 20]),
                Capabilities {
                    extended: false,
                    fast: true,
                    dht: false,
                },
            );
            let data = data.clone();
            let flag = flag.clone();
            tokio::spawn(async move {
                let Ok(mut peer) = PeerConnection::open(sock, &local, Role::Inbound).await else {
                    return;
                };
                if peer.send_fast(FastMessage::HaveAll).await.is_err()
                    || peer.send(&Message::Interested).await.is_err()
                {
                    return;
                }
                while let Ok(frame) = peer.receive().await {
                    let r = match frame {
                        Frame::Control(Control::Base(Message::Interested)) => {
                            if peer.send(&Message::Unchoke).await.is_err() {
                                return;
                            }
                            continue;
                        }
                        Frame::Control(Control::Base(Message::Unchoke)) => {
                            flag.store(true, Ordering::Release);
                            continue;
                        }
                        Frame::Control(Control::Base(Message::Choke)) => {
                            flag.store(false, Ordering::Release);
                            continue;
                        }
                        Frame::Control(Control::Base(Message::Request(r))) => r,
                        _ => continue,
                    };
                    let start = (r.index as u64 * piece_len + r.begin as u64) as usize;
                    let block = &data[start..start + r.length as usize];
                    if peer.send_piece(r.index, r.begin, block).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    (addr, unchoked)
}

/// A peer that completes the handshake and then says nothing (no bitfield), so
/// the engine holds it unjoined for its join wait. Returns its address and the
/// number of its connections still open.
pub async fn silent_peer(fx: &Fixture) -> (SocketAddr, Arc<std::sync::atomic::AtomicUsize>) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ih = fx.info_hash;
    let open = Arc::new(AtomicUsize::new(0));
    let count = open.clone();
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = listener.accept().await else {
                return;
            };
            let mut id = [3u8; 20];
            id[1] = addr.port() as u8;
            id[2] = (addr.port() >> 8) as u8;
            let local = Handshake::new(
                ih,
                Id20::new(id),
                Capabilities {
                    extended: false,
                    fast: false,
                    dht: false,
                },
            );
            let count = count.clone();
            tokio::spawn(async move {
                let Ok(mut peer) = PeerConnection::open(sock, &local, Role::Inbound).await else {
                    return;
                };
                count.fetch_add(1, Ordering::AcqRel);
                while peer.receive().await.is_ok() {}
                count.fetch_sub(1, Ordering::AcqRel);
            });
        }
    });
    (addr, open)
}
