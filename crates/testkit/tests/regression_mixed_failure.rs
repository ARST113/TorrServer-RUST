//! Regression (DESIGN §7, parole): a piece a reader waits on fails its hash, and
//! two equally fast peers refetch it, one of which always sends bad data. The
//! critical push alternates blocks between them, so without parole every
//! generation mixes good and bad blocks and fails: no sole-contributor strike, no
//! verified copy for smart-ban, a livelock (one CI trace: 2,814 resets in 20 s).
//!
//! The later cases are a malicious bad peer that plays parole itself: it owns a
//! generation and stops before the end (refuses, goes silent, chokes us), answers
//! timed-out requests late so that its block lands last, or refuses one block
//! forever. Each once livelocked or stalled the piece; a parole generation now
//! has one owner the scheduler picks, accepts nothing late, and is dropped when
//! its owner stops, so each must end with the piece verified.
#![allow(clippy::unwrap_used)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use seedpipe_sched::{Command, Event, MediaHints, SchedConfig, Scheduler};
use seedpipe_testkit::budget::CountingBudget;
use seedpipe_types::{
    BitSet, BlockKey, FileIdx, Gen, Geometry, PeerSlot, PieceIdx, ReaderId, ticks,
};

const KIB: u64 = 1024;

#[derive(Clone, Copy, PartialEq)]
enum Defect {
    /// The bad peer answers every request.
    None,
    /// From generation 1 it rejects (BEP 6) the last block of piece 3.
    Reject,
    /// From generation 1 it never answers the last block of piece 3.
    Silent,
    /// From generation 1 it chokes us instead of sending the last block of
    /// piece 3, rejects what was pending (as a Fast peer does at a choke), and
    /// unchokes us once the generation is hashed.
    Choke,
    /// From generation 1 it holds back its requests for piece 3's blocks from
    /// `from` on, ignores our Cancels, and sends them all in one burst: with
    /// `oracle` right after the good peer's first block of the generation
    /// lands, else at the timeout it predicts from its own round trip (as we
    /// compute it) plus 100 ms. Either way its block used to land last, so the
    /// good peer was barred each generation (round-4 review, major 1).
    LateBurst { from: u16, oracle: bool },
    /// From generation 1, once it sent a block of piece 3 and holds two more
    /// requests, it refuses one and keeps refusing that block; it sends nothing
    /// else while the good peer has the refused block queued, so its held
    /// blocks land after the good peer's (round-4 review, major 2).
    RejectReturn,
    /// As `RejectReturn`, but it chokes us (rejecting the request) instead,
    /// and unchokes us once the good peer has been asked for piece 3.
    ChokeReturn,
    /// The good peer answers its block-0 request of generation 3 three seconds
    /// late (honest jitter), and from generation 4 the bad peer refuses block 1
    /// every time it is asked, keeping one request outstanding so it is never
    /// snubbed (round-4 review, major 2 precondition (a)).
    RefuseForever,
    /// It refuses block 2 and sends block 3 only after the good peer's block 2
    /// landed (round-4 review, minor).
    RejectThenLast,
    /// As `RejectThenLast` through generation 3; then it is silent on block 2,
    /// refuses block 3 until block 2's request is about to time out, and sends
    /// block 3 the moment we Cancel block 2 (round-4 review, minor oracle).
    Oracle,
    /// As `RejectThenLast` through generation 3, then it refuses block 2 every
    /// time (round-4 review, major 2 via the bar).
    Spin,
}

struct Case {
    /// The bad peer takes slot 0, so it is scanned first.
    bad_first: bool,
    /// The good peer answers a request only once it is 30 ms old, so the bad
    /// peer wins the first block of each generation and owns it.
    good_lags: bool,
    defect: Defect,
    /// Piece length in KiB.
    piece_kib: u64,
    /// The good peer sends at most one block per this many ms.
    good_gap_ms: u64,
}

impl Case {
    fn new(bad_first: bool, good_lags: bool, defect: Defect) -> Self {
        Self {
            bad_first,
            good_lags,
            defect,
            piece_kib: 64,
            good_gap_ms: 0,
        }
    }
}

struct Outcome {
    failures: u32,
    done: bool,
    banned: bool,
    invariants: Result<(), String>,
}

fn run(case: &Case) -> Outcome {
    let pl = case.piece_kib * KIB;
    let geom = Arc::new(Geometry::new(pl as u32, &[4 * pl]).unwrap());
    let np = geom.num_pieces() as usize;
    let cfg = SchedConfig::default();
    let mut s = Scheduler::new(geom.clone(), cfg.clone());
    let mut b = CountingBudget::new(1024, 64);
    let mut out = Vec::new();
    let start = ticks::secs(100);
    let mut now = start;
    let (good, bad) = if case.bad_first {
        (PeerSlot(1), PeerSlot(0))
    } else {
        (PeerSlot(0), PeerSlot(1))
    };
    let tick = if case.good_lags {
        ticks::ms(10)
    } else {
        ticks::ms(100)
    };
    for p in [PeerSlot(0), PeerSlot(1)] {
        let mut has = BitSet::full(np);
        if p == good {
            has.set(3, false);
        }
        s.on(
            Event::PeerJoined {
                peer: p,
                has,
                fast: true,
                reqq: 250,
                origin: std::net::SocketAddr::from(([10, 0, 0, p.0 as u8], 6881)),
            },
            now,
            &mut b,
            &mut out,
        );
        s.on(Event::Unchoked(p), now, &mut b, &mut out);
    }
    s.on(
        Event::ReaderOpen {
            id: ReaderId(1),
            file: FileIdx(0),
            pos: 0,
            end: None,
            hints: MediaHints::default(),
        },
        now,
        &mut b,
        &mut out,
    );
    let d = case.defect;
    // Requests a peer has yet to answer, with the time they were made.
    let mut queues: HashMap<u32, VecDeque<(BlockKey, Gen, u64)>> = HashMap::new();
    // Who sent each block first, by (piece, generation, block).
    let mut owner: HashMap<(u32, u32, u16), u32> = HashMap::new();
    let mut alive = [true, true];
    let mut failures = 0u32;
    let mut published = [false; 4];
    // The bad peer has choked us (Choke: until piece 3's generation is hashed).
    let mut bad_choked = false;
    let mut last_tick = now;
    let mut good_free_at = 0u64;
    // LateBurst: held requests, and the bad peer's own round-trip EWMA.
    let mut held: Vec<(BlockKey, Gen, u64)> = Vec::new();
    let mut rtt: Option<u64> = None;
    let mut good_blocks: HashMap<u32, u32> = HashMap::new();
    // RejectReturn / ChokeReturn: per generation, whether it has played its
    // trick, the blocks it refused, and its piece-3 blocks sent.
    let mut tricked: HashSet<u32> = HashSet::new();
    let mut refused: HashSet<(u32, u16)> = HashSet::new();
    let mut bad_sent: HashMap<u32, u32> = HashMap::new();
    let mut choke_round = 0usize;
    // Oracle: when block 2 was asked, when we cancelled it, and the timeout the
    // bad peer infers from that.
    let mut b2_at: HashMap<u32, u64> = HashMap::new();
    let mut b2_cancelled: HashSet<u32> = HashSet::new();
    let mut b3_taken: HashSet<u32> = HashSet::new();
    let mut est_to = ticks::ms(2000);
    for round in 0..2_000_000usize {
        if d == Defect::ChokeReturn && bad_choked {
            let good_asked = queues
                .get(&good.0)
                .is_some_and(|q| q.iter().any(|(k, _, _)| k.piece.0 == 3));
            if good_asked || round > choke_round + 50 {
                bad_choked = false;
                s.on(Event::Unchoked(bad), now, &mut b, &mut out);
            }
        }
        let cmds = std::mem::take(&mut out);
        for c in cmds {
            match c {
                Command::Request {
                    peer,
                    key,
                    generation,
                    ..
                } => {
                    if peer == bad && key.piece.0 == 3 && key.block == 2 {
                        b2_at.entry(generation.0).or_insert(now);
                    }
                    if let Defect::LateBurst { from, .. } = d
                        && peer == bad
                        && key.piece.0 == 3
                        && generation.0 >= 1
                        && key.block >= from
                    {
                        held.push((key, generation, now));
                    } else {
                        queues
                            .entry(peer.0)
                            .or_default()
                            .push_back((key, generation, now));
                    }
                }
                Command::Retract { peer, key } | Command::Cancel { peer, key } => {
                    // LateBurst ignores our Cancels: `held` stays.
                    if let Some(q) = queues.get_mut(&peer.0) {
                        q.retain(|(k, _, _)| *k != key);
                    }
                    if d == Defect::Oracle && peer == bad && key.piece.0 == 3 && key.block == 2 {
                        let g = s.piece_generation(PieceIdx(3)).map_or(0, |g| g.0);
                        if g >= 4
                            && b2_cancelled.insert(g)
                            && let Some(&t) = b2_at.get(&g)
                        {
                            est_to = now.saturating_sub(t).saturating_sub(ticks::ms(31));
                        }
                    }
                }
                Command::Hash {
                    piece,
                    generation,
                    to,
                    ..
                } => {
                    let nb = geom.piece_size(piece).div_ceil(16 * 1024) as u16;
                    if to == geom.piece_size(piece) {
                        // Piece 3 verifies only if the good peer sent every block.
                        let ok = piece.0 != 3
                            || (0..nb)
                                .all(|bk| owner.get(&(piece.0, generation.0, bk)) == Some(&good.0));
                        if !ok {
                            failures += 1;
                        }
                        if piece.0 == 3 && bad_choked && d == Defect::Choke {
                            bad_choked = false;
                            s.on(Event::Unchoked(bad), now, &mut b, &mut out);
                        }
                        // The good peer gets piece 3 once the bad peer's sole copy failed.
                        if !ok && piece.0 == 3 && generation.0 == 0 {
                            s.on(
                                Event::Have {
                                    peer: good,
                                    piece: PieceIdx(3),
                                },
                                now,
                                &mut b,
                                &mut out,
                            );
                        }
                        s.on(
                            Event::HashProgress {
                                piece,
                                generation,
                                upto: to,
                                verdict: Some(ok),
                            },
                            now,
                            &mut b,
                            &mut out,
                        );
                    } else {
                        s.on(
                            Event::HashProgress {
                                piece,
                                generation,
                                upto: to,
                                verdict: None,
                            },
                            now,
                            &mut b,
                            &mut out,
                        );
                    }
                }
                Command::Publish { piece, .. } => published[piece.usize()] = true,
                Command::Disconnect { peer, .. } => {
                    alive[peer.0 as usize] = false;
                    queues.remove(&peer.0);
                    if peer == bad {
                        held.clear();
                    }
                }
                _ => {}
            }
        }
        if published.iter().all(|&x| x) || failures > 50 || now > start + ticks::secs(3600) {
            break;
        }
        // LateBurst: the held blocks, all at once.
        if let Defect::LateBurst { oracle, .. } = d
            && alive[bad.0 as usize]
            && !held.is_empty()
        {
            let fire = if oracle {
                good_blocks.get(&held[0].1.0).copied().unwrap_or(0) >= 1
            } else {
                let rtt = rtt.unwrap_or(cfg.initial_rtt) as f64;
                let to = ((rtt * cfg.req_timeout_rtt_mult) as u64)
                    .clamp(cfg.req_timeout_min, cfg.req_timeout_max);
                held.iter().map(|h| h.2).min().unwrap() + to + ticks::ms(100) <= now
            };
            if fire {
                for (key, generation, at) in std::mem::take(&mut held) {
                    let lat = now + 1000 - at;
                    rtt = Some(rtt.map_or(lat, |r| (r * 7 + lat) / 8));
                    let k = (key.piece.0, generation.0, key.block);
                    let dup = owner.contains_key(&k);
                    if !dup {
                        owner.insert(k, bad.0);
                    }
                    now += ticks::ms(1);
                    s.on(
                        Event::BlockDone {
                            peer: bad,
                            key,
                            generation,
                            dup,
                        },
                        now,
                        &mut b,
                        &mut out,
                    );
                }
                continue;
            }
        }
        // Both peers serve one request each per round, in slot order (equal speed).
        let mut any = false;
        for p in [PeerSlot(0), PeerSlot(1)] {
            if !alive[p.0 as usize] || (p == bad && bad_choked) {
                continue;
            }
            // The bad peer sends piece 3's first copy last, once all else verified.
            let others_pending = !published[0] || !published[1] || !published[2];
            if p == bad
                && others_pending
                && let Some(q) = queues.get_mut(&p.0)
            {
                if let Some(i) = q.iter().position(|(k, g, _)| !(k.piece.0 == 3 && g.0 == 0)) {
                    let x = q.remove(i).unwrap();
                    q.push_front(x);
                } else if !q.is_empty() {
                    continue;
                }
            }
            if p == good {
                let lag = if case.good_lags || case.good_gap_ms > 0 {
                    ticks::ms(30)
                } else {
                    0
                };
                if now < good_free_at
                    || queues
                        .get(&p.0)
                        .and_then(|q| q.front())
                        .is_some_and(|x| now - x.2 < lag)
                {
                    continue;
                }
                if case.good_gap_ms > 0 && queues.get(&p.0).is_some_and(|q| !q.is_empty()) {
                    good_free_at = now + ticks::ms(case.good_gap_ms);
                }
                // RefuseForever: honest jitter on generation 3's block 0.
                if d == Defect::RefuseForever
                    && let Some(q) = queues.get_mut(&p.0)
                    && let Some(i) = q
                        .iter()
                        .position(|(k, g, _)| k.piece.0 == 3 && g.0 == 3 && k.block == 0)
                    && now - q[i].2 < ticks::secs(3)
                {
                    let x = q.remove(i).unwrap();
                    let alone = q.is_empty();
                    q.push_back(x);
                    if alone {
                        continue;
                    }
                }
            }
            if p == bad
                && let Some(&(key, generation, _)) = queues.get(&p.0).and_then(|q| q.front())
                && key.piece.0 == 3
                && generation.0 >= 1
            {
                let g = generation.0;
                let sent = bad_sent.get(&g).copied().unwrap_or(0);
                let pend3 = queues[&p.0]
                    .iter()
                    .filter(|(k, gg, _)| k.piece.0 == 3 && gg.0 == g)
                    .count();
                let q = queues.get_mut(&p.0).unwrap();
                let rotate = |q: &mut VecDeque<(BlockKey, Gen, u64)>| {
                    if q.len() > 1 {
                        let x = q.pop_front().unwrap();
                        q.push_back(x);
                    }
                };
                match d {
                    Defect::RejectReturn | Defect::ChokeReturn => {
                        let first = !tricked.contains(&g) && sent >= 1 && pend3 >= 2;
                        if first || (d == Defect::RejectReturn && refused.contains(&(g, key.block)))
                        {
                            q.pop_front();
                            now += ticks::ms(1);
                            if d == Defect::ChokeReturn {
                                s.on(Event::Choked(p), now, &mut b, &mut out);
                                bad_choked = true;
                                choke_round = round;
                            } else {
                                s.on(Event::Sent { peer: p, key }, now, &mut b, &mut out);
                            }
                            s.on(
                                Event::Rejected {
                                    peer: p,
                                    key,
                                    refused: true,
                                },
                                now,
                                &mut b,
                                &mut out,
                            );
                            refused.insert((g, key.block));
                            tricked.insert(g);
                            any = true;
                            continue;
                        }
                        // Hold everything while the good peer has the refused block.
                        let good_has = queues.get(&good.0).is_some_and(|q| {
                            q.iter().any(|(k, gg, _)| {
                                k.piece.0 == 3
                                    && gg.0 == g
                                    && (d == Defect::ChokeReturn || refused.contains(&(g, k.block)))
                            })
                        });
                        if tricked.contains(&g) && good_has {
                            continue;
                        }
                    }
                    Defect::RefuseForever if g > 3 && key.block == 1 => {
                        q.pop_front();
                        now += ticks::ms(1);
                        s.on(Event::Sent { peer: p, key }, now, &mut b, &mut out);
                        s.on(
                            Event::Rejected {
                                peer: p,
                                key,
                                refused: true,
                            },
                            now,
                            &mut b,
                            &mut out,
                        );
                        continue;
                    }
                    Defect::Oracle if g >= 4 && key.block == 2 => {
                        // Silent on block 2.
                        rotate(q);
                        continue;
                    }
                    Defect::Oracle if g >= 4 && key.block == 3 => {
                        let age = b2_at.get(&g).map_or(0, |t| now - t);
                        if !b3_taken.contains(&g) {
                            if age + ticks::ms(50) < est_to {
                                q.pop_front();
                                now += ticks::ms(1);
                                s.on(
                                    Event::Rejected {
                                        peer: p,
                                        key,
                                        refused: true,
                                    },
                                    now,
                                    &mut b,
                                    &mut out,
                                );
                                any = true;
                                continue;
                            }
                            b3_taken.insert(g);
                        }
                        if !b2_cancelled.contains(&g) {
                            rotate(q);
                            continue;
                        }
                        // Cancel seen: send block 3 now.
                    }
                    Defect::RejectThenLast | Defect::Oracle | Defect::Spin
                        if key.block == 2
                            && (d == Defect::RejectThenLast || g < 4 || d == Defect::Spin) =>
                    {
                        q.pop_front();
                        now += ticks::ms(1);
                        s.on(
                            Event::Rejected {
                                peer: p,
                                key,
                                refused: true,
                            },
                            now,
                            &mut b,
                            &mut out,
                        );
                        continue;
                    }
                    Defect::RejectThenLast | Defect::Oracle | Defect::Spin
                        if key.block == 3
                            && (d == Defect::RejectThenLast || g < 4)
                            && owner.get(&(3, g, 2)) != Some(&good.0) =>
                    {
                        rotate(q);
                        continue;
                    }
                    _ => {}
                }
            }
            if let Some((key, generation, at)) = queues.get_mut(&p.0).and_then(VecDeque::pop_front)
            {
                any = true;
                if p == bad
                    && matches!(d, Defect::Reject | Defect::Silent | Defect::Choke)
                    && key.piece.0 == 3
                    && key.block == 3
                    && generation.0 >= 1
                {
                    now += ticks::ms(1);
                    if d == Defect::Choke {
                        let pending: Vec<_> = std::iter::once(key)
                            .chain(queues.remove(&p.0).into_iter().flatten().map(|x| x.0))
                            .collect();
                        s.on(Event::Choked(p), now, &mut b, &mut out);
                        for key in pending {
                            s.on(
                                Event::Rejected {
                                    peer: p,
                                    key,
                                    refused: true,
                                },
                                now,
                                &mut b,
                                &mut out,
                            );
                        }
                        bad_choked = true;
                    }
                    if d == Defect::Reject {
                        s.on(
                            Event::Rejected {
                                peer: p,
                                key,
                                refused: true,
                            },
                            now,
                            &mut b,
                            &mut out,
                        );
                    }
                    continue;
                }
                let k = (key.piece.0, generation.0, key.block);
                let dup = owner.contains_key(&k);
                if !dup {
                    owner.insert(k, p.0);
                    if key.piece.0 == 3 {
                        if p == good {
                            *good_blocks.entry(generation.0).or_default() += 1;
                        } else {
                            *bad_sent.entry(generation.0).or_default() += 1;
                        }
                    }
                }
                now += ticks::ms(1);
                if p == bad {
                    let lat = now - at;
                    rtt = Some(rtt.map_or(lat, |r| (r * 7 + lat) / 8));
                }
                s.on(Event::Sent { peer: p, key }, now, &mut b, &mut out);
                s.on(
                    Event::BlockDone {
                        peer: p,
                        key,
                        generation,
                        dup,
                    },
                    now,
                    &mut b,
                    &mut out,
                );
            }
        }
        if !any {
            now += tick;
            s.on(Event::Tick, now, &mut b, &mut out);
            last_tick = now;
        } else if now >= last_tick + tick {
            s.on(Event::Tick, now, &mut b, &mut out);
            last_tick = now;
        }
    }
    Outcome {
        failures,
        done: published.iter().all(|&x| x),
        banned: !alive[bad.0 as usize],
        invariants: s.check_invariants(&b).map_err(|v| format!("{v:?}")),
    }
}

fn check(case: &Case, max_failures: u32) {
    let o = run(case);
    assert!(
        o.done,
        "livelock or stall: {} hash failures, bad peer banned: {}",
        o.failures, o.banned
    );
    assert!(o.failures <= max_failures, "{} hash failures", o.failures);
    assert_eq!(o.invariants, Ok(()));
}

/// Every placement of the two peers.
fn check_all(defect: Defect, max_failures: u32) {
    for (bad_first, good_lags) in [(true, true), (false, false), (true, false), (false, true)] {
        let o = run(&Case::new(bad_first, good_lags, defect));
        assert!(
            o.done && o.failures <= max_failures,
            "bad_first={bad_first} good_lags={good_lags}: {} hash failures, done {}, banned {}",
            o.failures,
            o.done,
            o.banned
        );
        assert_eq!(o.invariants, Ok(()));
    }
}

#[test]
fn a_bad_peer_mixed_into_a_waited_piece_does_not_livelock() {
    // The bad peer's sole copy, two mixed generations, then parole.
    check(&Case::new(false, false, Defect::None), 4);
}

#[test]
fn a_bad_owner_that_rejects_its_last_block_gives_way() {
    // As above, plus the parole generation the bad owner gave up.
    check(&Case::new(true, true, Defect::Reject), 5);
}

#[test]
fn a_bad_owner_that_chokes_us_before_its_last_block_gives_way() {
    check(&Case::new(true, true, Defect::Choke), 5);
}

#[test]
fn a_bad_owner_that_never_sends_its_last_block_gives_way() {
    check(&Case::new(true, true, Defect::Silent), 5);
}

#[test]
fn a_late_burst_after_the_good_peers_first_block_does_not_bar_it() {
    for from in [1, 2, 3] {
        check(
            &Case::new(true, true, Defect::LateBurst { from, oracle: true }),
            5,
        );
    }
}

#[test]
fn a_late_burst_timed_from_our_timeout_does_not_bar_the_good_peer() {
    // 1 MiB piece, the last 4 blocks held, the good peer one block per 30 ms:
    // the burst lands between the good peer's takeover blocks.
    let case = Case {
        piece_kib: 1024,
        good_gap_ms: 30,
        ..Case::new(
            true,
            true,
            Defect::LateBurst {
                from: 60,
                oracle: false,
            },
        )
    };
    check(&case, 5);
}

#[test]
fn a_bad_owner_that_refuses_and_returns_gives_way() {
    check_all(Defect::RejectReturn, 5);
}

#[test]
fn a_bad_owner_that_chokes_and_returns_gives_way() {
    check_all(Defect::ChokeReturn, 5);
}

#[test]
fn a_bad_owner_that_refuses_one_block_forever_does_not_stall_the_piece() {
    check_all(Defect::RefuseForever, 5);
}

#[test]
fn a_bad_owner_that_refuses_then_sends_last_gives_way() {
    check(&Case::new(true, true, Defect::RejectThenLast), 5);
    check(&Case::new(true, true, Defect::Spin), 5);
}

#[test]
fn a_bad_owner_timing_its_block_to_our_cancel_gives_way() {
    check(&Case::new(true, true, Defect::Oracle), 5);
}
