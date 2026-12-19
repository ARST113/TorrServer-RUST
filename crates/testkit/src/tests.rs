//! Tests of the simulator itself, independent of the real scheduler: exact timing
//! of the peer model, cancel/retract semantics, hashing, store enforcement, players
//! and the latency measurement (against a hand-computed expectation).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use seedpipe_sched::{Command, Event, SchedConfig, Violation};
use seedpipe_types::{Admit, BlockKey, Gen, Geometry, PeerSlot, PieceIdx, SlabBudget, Tick, ticks};

use crate::driver::{Driver, FnDriver};
use crate::naive::{NaiveConfig, NaiveScheduler};
use crate::report::SimReport;
use crate::spec::{Action, Holdings, Jitter, KIB, MIB, PeerSpec, PlaySpec, Scenario};
use crate::{run_with, scenarios};

type Log = Rc<RefCell<Vec<(Tick, Event)>>>;

/// 16 KiB per 10 ms.
const RATE_10MS: u64 = 1_638_400;
/// 16 KiB per 100 ms.
const RATE_100MS: u64 = 163_840;

fn base(piece_len: u32, file: u64) -> Scenario {
    let mut s = Scenario::new("unit", 1, piece_len, &[file]).duration(ticks::secs(5));
    s.net.outbox_delay = 0;
    s
}

/// Run with a closure driver; returns the report and every event the driver saw.
fn run_fn<F>(scn: &Scenario, f: F) -> (SimReport, Vec<(Tick, Event)>)
where
    F: FnMut(&Event, Tick, &mut dyn SlabBudget, &mut Vec<Command>) + 'static,
{
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let l2 = log.clone();
    let mut f = f;
    let rep = run_with(scn, move |_, _| {
        FnDriver(
            move |ev: &Event, now: Tick, b: &mut dyn SlabBudget, out: &mut Vec<Command>| {
                l2.borrow_mut().push((now, ev.clone()));
                f(ev, now, b, out);
            },
        )
    });
    let events = log.borrow().clone();
    (rep, events)
}

fn req(peer: u32, piece: u32, block: u16) -> Command {
    Command::Request {
        peer: PeerSlot(peer),
        key: BlockKey::new(piece, block),
        generation: Gen(0),
        critical: false,
    }
}

fn reserve(b: &mut dyn SlabBudget, n: u32) {
    assert!(b.try_reserve(n, Admit::Normal).is_ok());
}

fn block_done_times(ev: &[(Tick, Event)]) -> Vec<(Tick, BlockKey, bool)> {
    ev.iter()
        .filter_map(|(t, e)| match e {
            Event::BlockDone { key, dup, .. } => Some((*t, *key, *dup)),
            _ => None,
        })
        .collect()
}

/// Interest on join, then `then` once the first Unchoked arrives.
fn on_unchoke(
    mut then: impl FnMut(&mut dyn SlabBudget, &mut Vec<Command>) + 'static,
) -> impl FnMut(&Event, Tick, &mut dyn SlabBudget, &mut Vec<Command>) + 'static {
    let mut done = false;
    move |ev, _now, b, out| match ev {
        Event::PeerJoined { peer, .. } => out.push(Command::Interest {
            peer: *peer,
            on: true,
        }),
        Event::Unchoked(_) if !done => {
            done = true;
            then(b, out);
        }
        _ => {}
    }
}

#[test]
fn peer_timing_is_exact() {
    let scn = base(256 * KIB as u32, MIB).peer(PeerSpec::seeder(RATE_10MS, ticks::ms(100)));
    let (rep, ev) = run_fn(
        &scn,
        on_unchoke(|b, out| {
            reserve(b, 1);
            out.extend([req(0, 0, 0), req(0, 0, 1), req(0, 0, 2)]);
        }),
    );
    rep.assert_clean();
    // Join at 0, HaveAll, Interested reaches the peer at 50 ms, Unchoke arrives at
    // 100 ms; requests reach it at 150 ms; 10 ms per block; 50 ms back.
    assert!(matches!(ev[0], (0, Event::PeerJoined { fast: true, .. })));
    assert!(matches!(ev[1], (0, Event::HaveAll { .. })));
    assert!(
        ev.iter()
            .any(|e| *e == (ticks::ms(100), Event::Unchoked(PeerSlot(0))))
    );
    assert!(ev.iter().any(|e| *e
        == (
            ticks::ms(100),
            Event::Sent {
                peer: PeerSlot(0),
                key: BlockKey::new(0, 2)
            }
        )));
    let times: Vec<Tick> = block_done_times(&ev).iter().map(|x| x.0).collect();
    assert_eq!(times, vec![ticks::ms(210), ticks::ms(220), ticks::ms(230)]);
    assert_eq!(rep.bytes.downloaded, 3 * 16 * KIB);
    assert_eq!(rep.bytes.committed, 3 * 16 * KIB);
    assert_eq!(rep.peers[0].blocks_sent, 3);
}

#[test]
fn throughput_follows_rate() {
    let mut scn = base(MIB as u32, 256 * MIB)
        .peer(PeerSpec::seeder(2_000_000, ticks::ms(20)))
        .duration(ticks::secs(11));
    scn = scn.player(PlaySpec::download()).at(
        ticks::secs(1),
        Action::Open {
            player: 0,
            file: 0,
            off: 0,
        },
    );
    let rep = run_with(&scn, |g, _| {
        NaiveScheduler::new(
            g,
            NaiveConfig {
                depth: 64,
                window_pieces: 4,
            },
        )
    });
    rep.assert_clean();
    // ~10 s at 2 MB/s once requests flow (minus one RTT).
    let got = rep.bytes.downloaded as f64;
    assert!((19.0e6..20.1e6).contains(&got), "downloaded {got}");
    assert_eq!(rep.bytes.dup + rep.bytes.stale, 0);
}

#[test]
fn duplicate_copy_is_reported_dup() {
    let scn = base(256 * KIB as u32, MIB)
        .peer(PeerSpec::seeder(RATE_10MS, ticks::ms(100)))
        .peer(PeerSpec::seeder(RATE_10MS, ticks::ms(140)));
    let mut unchoked = 0;
    let (rep, ev) = run_fn(&scn, move |ev, _, b, out| match ev {
        Event::PeerJoined { peer, .. } => out.push(Command::Interest {
            peer: *peer,
            on: true,
        }),
        Event::Unchoked(p) => {
            unchoked += 1;
            if unchoked == 1 {
                reserve(b, 1);
            }
            out.push(req(p.0, 0, 0));
        }
        _ => {}
    });
    rep.assert_clean();
    let d = block_done_times(&ev);
    assert_eq!(d.len(), 2);
    assert!(!d[0].2 && d[1].2, "second copy is a dup: {d:?}");
    assert_eq!(rep.bytes.dup, 16 * KIB);
    assert!((rep.dup_pct() - 50.0).abs() < 1e-9);
}

fn cancel_run(peer: PeerSpec) -> (SimReport, Vec<(Tick, Event)>) {
    let scn = base(256 * KIB as u32, MIB).peer(peer);
    let mut cancelled = false;
    run_fn(&scn, move |ev, _, b, out| match ev {
        Event::PeerJoined { peer, .. } => out.push(Command::Interest {
            peer: *peer,
            on: true,
        }),
        Event::Unchoked(_) => {
            reserve(b, 3);
            out.extend((0..10).map(|k| req(0, 0, k)));
        }
        Event::BlockDone { .. } if !cancelled => {
            cancelled = true;
            out.extend((1..10).map(|k| Command::Cancel {
                peer: PeerSlot(0),
                key: BlockKey::new(0, k),
            }));
        }
        _ => {}
    })
}

#[test]
fn cancel_honored_by_normal_peer() {
    let (rep, ev) = cancel_run(PeerSpec::seeder(RATE_100MS, ticks::ms(100)));
    rep.assert_clean();
    // Block 0 arrives at 300 ms; the Cancel reaches the peer at 350 ms, when block 1
    // is out and block 2 is being sent. Blocks 3..9 are dropped and rejected, and
    // the rejects (acknowledgements of our Cancel) are not reported as `Rejected`.
    let d = block_done_times(&ev);
    assert_eq!(
        d.iter().map(|x| x.1.block).collect::<Vec<_>>(),
        vec![0, 1, 2]
    );
    assert_eq!(rep.bytes.cancelled_arrived, 2 * 16 * KIB);
    assert_eq!(rep.peers[0].cancels_received, 9);
    assert_eq!(rep.peers[0].cancels_honored, 7);
    assert_eq!(rep.peers[0].rejects_sent, 7);
    assert!(!ev.iter().any(|e| matches!(e.1, Event::Rejected { .. })));
    assert_eq!(rep.commands.cancel_sent, 9);
}

#[test]
fn cancel_ignored_by_fifo_peer() {
    let (rep, ev) = cancel_run(PeerSpec::seeder(RATE_100MS, ticks::ms(100)).ignores_cancel());
    rep.assert_clean();
    assert_eq!(block_done_times(&ev).len(), 10);
    assert_eq!(rep.bytes.cancelled_arrived, 9 * 16 * KIB);
    assert_eq!(rep.peers[0].cancels_honored, 0);
    assert!((rep.cancelled_arrived_pct() - 90.0).abs() < 1e-9);
}

#[test]
fn retry_after_a_silent_cancel_is_a_live_request() {
    let key = BlockKey::new(0, 1);
    let scn = base(256 * KIB as u32, MIB)
        .peer(PeerSpec::seeder(RATE_100MS, ticks::ms(100)).fast(false))
        .player(PlaySpec::download())
        .at(
            ticks::secs(3),
            Action::Open {
                player: 0,
                file: 0,
                off: 0,
            },
        );
    let mut cancelled = false;
    let (rep, ev) = run_fn(&scn, move |ev, _, b, out| match ev {
        Event::PeerJoined { peer, .. } => out.push(Command::Interest {
            peer: *peer,
            on: true,
        }),
        Event::Unchoked(_) => {
            reserve(b, 1);
            out.extend([req(0, 0, 0), req(0, 0, 1)]);
        }
        Event::Sent { key: sent, .. } if *sent == key && !cancelled => {
            cancelled = true;
            out.push(Command::Cancel {
                peer: PeerSlot(0),
                key,
            });
        }
        Event::ReaderOpen { .. } => out.push(req(0, 0, 1)),
        _ => {}
    });
    rep.assert_clean();
    assert_eq!(rep.peers[0].cancels_honored, 1);
    assert!(
        block_done_times(&ev)
            .iter()
            .any(|(_, arrived, dup)| *arrived == key && !dup)
    );
    assert_eq!(rep.bytes.cancelled_arrived, 0);
}

/// A peer without Fast drops a cancelled request silently. When the piece is reset
/// and the block asked for again, the block that arrives answers the new request,
/// not the old one.
#[test]
fn a_block_after_a_silent_cancel_and_a_reset_answers_the_new_request() {
    let key = BlockKey::new(0, 1);
    let scn = base(256 * KIB as u32, MIB)
        .peer(PeerSpec::seeder(RATE_100MS, ticks::ms(100)).fast(false))
        .player(PlaySpec::download())
        .at(
            ticks::secs(3),
            Action::Open {
                player: 0,
                file: 0,
                off: 0,
            },
        );
    let mut cancelled = false;
    let (rep, ev) = run_fn(&scn, move |ev, _, b, out| match ev {
        Event::PeerJoined { peer, .. } => out.push(Command::Interest {
            peer: *peer,
            on: true,
        }),
        Event::Unchoked(_) => {
            reserve(b, 1);
            out.extend([req(0, 0, 0), req(0, 0, 1)]);
        }
        Event::Sent { key: sent, .. } if *sent == key && !cancelled => {
            cancelled = true;
            out.push(Command::Cancel {
                peer: PeerSlot(0),
                key,
            });
        }
        Event::ReaderOpen { .. } => {
            out.push(Command::Reset {
                piece: PieceIdx(0),
                new_generation: Gen(1),
                strike: Default::default(),
            });
            out.push(Command::Request {
                peer: PeerSlot(0),
                key,
                generation: Gen(1),
                critical: false,
            });
        }
        _ => {}
    });
    rep.assert_clean();
    assert_eq!(rep.peers[0].cancels_honored, 1);
    assert!(
        ev.iter().any(|(_, e)| matches!(
            e,
            Event::BlockDone { key: k, generation: Gen(1), dup: false, .. } if *k == key
        )),
        "{:?}",
        block_done_times(&ev)
    );
    assert_eq!(rep.bytes.stale, 0);
}

#[test]
fn reader_reports_its_move_before_waiting_at_a_piece_boundary() {
    let mut scn = base(32 * KIB as u32, 128 * KIB)
        .peer(PeerSpec::seeder(RATE_10MS, ticks::ms(100)))
        .player(PlaySpec::download())
        .at(
            ticks::secs(1),
            Action::Open {
                player: 0,
                file: 0,
                off: 0,
            },
        );
    scn.net.moved_min_interval = 0;
    let (rep, events) = run_fn(&scn, |ev, _, b, out| match ev {
        Event::PeerJoined { peer, .. } => out.push(Command::Interest {
            peer: *peer,
            on: true,
        }),
        Event::Unchoked(_) => {
            reserve(b, 1);
            out.extend([req(0, 0, 0), req(0, 0, 1)]);
        }
        Event::BlockDone { key, .. } if *key == BlockKey::new(0, 1) => out.push(Command::Hash {
            piece: PieceIdx(0),
            generation: Gen(0),
            from: 0,
            to: 32 * 1024,
            inline_finish: false,
        }),
        Event::HashProgress {
            verdict: Some(true),
            ..
        } => {
            out.push(Command::Publish {
                piece: PieceIdx(0),
                generation: Gen(0),
            });
        }
        _ => {}
    });
    rep.assert_clean();
    let position_events: Vec<&Event> = events
        .iter()
        .map(|(_, event)| event)
        .filter(|event| {
            matches!(
                event,
                Event::ReaderMoved { .. } | Event::ReaderWaiting { .. }
            )
        })
        .collect();
    assert!(
        matches!(position_events.as_slice(), [Event::ReaderMoved { pos, .. }, Event::ReaderWaiting { piece: PieceIdx(1), .. }] if *pos == 32 * KIB)
    );
}

#[test]
fn retract_is_free_only_before_the_write() {
    let mut scn = base(256 * KIB as u32, MIB).peer(PeerSpec::seeder(RATE_10MS, ticks::ms(100)));
    scn.net.outbox_delay = ticks::ms(1);
    let (rep, ev) = run_fn(&scn, move |ev, _, b, out| match ev {
        Event::PeerJoined { peer, .. } => out.push(Command::Interest {
            peer: *peer,
            on: true,
        }),
        Event::Unchoked(_) => {
            reserve(b, 1);
            out.extend([req(0, 0, 0), req(0, 0, 1), req(0, 0, 2)]);
            out.push(Command::Retract {
                peer: PeerSlot(0),
                key: BlockKey::new(0, 1),
            });
        }
        Event::Sent { .. } => out.push(Command::Retract {
            peer: PeerSlot(0),
            key: BlockKey::new(0, 2),
        }),
        _ => {}
    });
    rep.assert_clean();
    assert_eq!(rep.commands.retract_free, 1);
    assert_eq!(rep.commands.retract_late, 1);
    // The late retract went out as a Cancel and reached the peer while block 2 was
    // still queued behind block 0.
    assert_eq!(rep.peers[0].requests_received, 2);
    assert_eq!(rep.peers[0].cancels_honored, 1);
    assert_eq!(
        block_done_times(&ev)
            .iter()
            .map(|x| x.1.block)
            .collect::<Vec<_>>(),
        vec![0]
    );
}

fn hash_run(peer: PeerSpec, publish_anyway: bool) -> (SimReport, Vec<(Tick, Event)>) {
    let scn = base(64 * KIB as u32, 256 * KIB).peer(peer);
    let mut got = 0;
    run_fn(&scn, move |ev, _, b, out| match ev {
        Event::PeerJoined { peer, .. } => out.push(Command::Interest {
            peer: *peer,
            on: true,
        }),
        Event::Unchoked(_) => {
            reserve(b, 1);
            out.extend((0..4).map(|k| req(0, 0, k)));
        }
        Event::BlockDone { .. } => {
            got += 1;
            if got == 4 {
                out.push(Command::Hash {
                    piece: PieceIdx(0),
                    generation: Gen(0),
                    from: 0,
                    to: 64 * 1024,
                    inline_finish: false,
                });
            }
        }
        Event::HashProgress {
            verdict: Some(ok), ..
        } if *ok || publish_anyway => {
            out.push(Command::Publish {
                piece: PieceIdx(0),
                generation: Gen(0),
            });
        }
        _ => {}
    })
}

#[test]
fn hash_pool_delay_and_verdict() {
    let (rep, ev) = hash_run(PeerSpec::seeder(RATE_10MS, ticks::ms(100)), false);
    rep.assert_clean();
    let last = block_done_times(&ev).last().map_or(0, |x| x.0);
    let (t, e) = ev
        .iter()
        .find(|e| matches!(e.1, Event::HashProgress { .. }))
        .cloned()
        .unwrap_or((0, Event::Tick));
    // 64 KiB at 500 MB/s = 131.072 µs, rounded up.
    assert_eq!(t - last, 132);
    assert_eq!(
        e,
        Event::HashProgress {
            piece: PieceIdx(0),
            generation: Gen(0),
            upto: 65536,
            verdict: Some(true)
        }
    );
    assert_eq!(rep.commands.publishes, 1);
}

#[test]
fn corrupt_peer_fails_hash_and_publish_is_refused() {
    let (rep, ev) = hash_run(
        PeerSpec::seeder(RATE_10MS, ticks::ms(100)).corrupt(1.0),
        true,
    );
    assert!(ev.iter().any(|e| matches!(
        e.1,
        Event::HashProgress {
            verdict: Some(false),
            ..
        }
    )));
    assert_eq!(rep.violation_count, 1, "{:?}", rep.violations);
    assert!(rep.violations[0].contains("I2"), "{:?}", rep.violations);
    assert!(rep.aborted.is_some());
    assert_eq!(rep.bytes.wrong_served, 0);
}

fn choke_run(fast: bool) -> (SimReport, Vec<(Tick, Event)>) {
    let scn = base(256 * KIB as u32, MIB)
        .peer(PeerSpec::seeder(RATE_100MS, ticks::ms(100)).fast(fast))
        .at(ticks::ms(400), Action::Choke(0));
    run_fn(
        &scn,
        on_unchoke(|b, out| {
            reserve(b, 2);
            out.extend((0..5).map(|k| req(0, 0, k)));
        }),
    )
}

#[test]
fn choke_drops_the_queue_and_rejects_it() {
    for fast in [true, false] {
        let (rep, ev) = choke_run(fast);
        rep.assert_clean();
        // Serving 150-250-350-450 ms: at the 400 ms choke block 2 is on the wire and
        // finishes; 3 and 4 are dropped. The Choke follows block 2 on the socket.
        let d = block_done_times(&ev);
        assert_eq!(
            d.iter().map(|x| (x.0, x.1.block)).collect::<Vec<_>>(),
            vec![
                (ticks::ms(300), 0),
                (ticks::ms(400), 1),
                (ticks::ms(500), 2)
            ]
        );
        let choke_at = ev
            .iter()
            .find(|e| matches!(e.1, Event::Choked(_)))
            .map(|e| e.0);
        assert_eq!(choke_at, Some(ticks::ms(500)));
        let rejected: Vec<u16> = ev
            .iter()
            .filter_map(|e| match e.1 {
                Event::Rejected { key, .. } => Some(key.block),
                _ => None,
            })
            .collect();
        assert_eq!(rejected, vec![3, 4], "fast={fast}");
    }
}

#[test]
fn jitter_never_reorders_a_connection() {
    let scn = base(MIB as u32, 4 * MIB).peer(
        PeerSpec::seeder(50_000_000, ticks::ms(40)).jitter(Jitter::Uniform { max: ticks::ms(30) }),
    );
    let (rep, ev) = run_fn(
        &scn,
        on_unchoke(|b, out| {
            reserve(b, 16);
            out.extend((0..64).map(|k| req(0, 0, k)));
        }),
    );
    rep.assert_clean();
    let order: Vec<u16> = block_done_times(&ev).iter().map(|x| x.1.block).collect();
    assert_eq!(order, (0..64).collect::<Vec<_>>());
}

#[test]
fn leave_drops_inflight_and_rejoin_reconnects() {
    let scn = base(256 * KIB as u32, MIB).peer(
        PeerSpec::seeder(RATE_100MS, ticks::ms(100))
            .leave_at(ticks::ms(320))
            .rejoin_after(ticks::ms(500)),
    );
    let (rep, ev) = run_fn(
        &scn,
        on_unchoke(|b, out| {
            reserve(b, 1);
            out.extend((0..4).map(|k| req(0, 0, k)));
        }),
    );
    rep.assert_clean();
    assert_eq!(
        block_done_times(&ev).len(),
        1,
        "only block 0 arrived before the peer left"
    );
    assert!(
        ev.iter()
            .any(|e| *e == (ticks::ms(320), Event::PeerLeft(PeerSlot(0))))
    );
    let joins: Vec<Tick> = ev
        .iter()
        .filter(|e| matches!(e.1, Event::PeerJoined { .. }))
        .map(|e| e.0)
        .collect();
    assert_eq!(joins, vec![0, ticks::ms(820)]);
    assert_eq!(rep.peers[0].joins, 2);
}

#[test]
fn request_without_reservation_is_a_violation() {
    let scn = base(256 * KIB as u32, MIB).peer(PeerSpec::seeder(RATE_10MS, ticks::ms(100)));
    let (rep, _) = run_fn(&scn, on_unchoke(|_, out| out.push(req(0, 0, 0))));
    assert_eq!(rep.violation_count, 1);
    assert!(
        rep.violations[0].contains("without reservation"),
        "{:?}",
        rep.violations
    );
}

#[test]
fn request_for_missing_piece_is_a_violation() {
    let scn = base(256 * KIB as u32, MIB)
        .peer(PeerSpec::seeder(RATE_10MS, ticks::ms(100)).holdings(Holdings::Pieces(vec![0..1])));
    let (rep, _) = run_fn(
        &scn,
        on_unchoke(|b, out| {
            reserve(b, 1);
            out.push(req(0, 2, 0));
        }),
    );
    assert!(
        rep.violations.first().is_some_and(|v| v.contains("I7")),
        "{:?}",
        rep.violations
    );
}

/// Wakes at fixed times, or (busy) always "now".
struct Timer {
    wakes: Vec<Tick>,
    busy: bool,
    seen: Rc<RefCell<Vec<Tick>>>,
    fail_after: Option<u32>,
    n: u32,
}

impl Driver for Timer {
    fn on(&mut self, ev: Event, now: Tick, _: &mut dyn SlabBudget, _: &mut Vec<Command>) {
        self.n += 1;
        if ev == Event::Tick {
            self.seen.borrow_mut().push(now);
            self.wakes.retain(|&w| w > now);
        }
    }
    fn next_wakeup(&self) -> Option<Tick> {
        if self.busy {
            Some(0)
        } else {
            self.wakes.first().copied()
        }
    }
    fn check_invariants(&self, _: &dyn SlabBudget) -> Result<(), Violation> {
        match self.fail_after {
            Some(k) if self.n >= k => Err(Violation("broken on purpose".into())),
            _ => Ok(()),
        }
    }
}

#[test]
fn ticks_are_delivered_at_next_wakeup() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let s2 = seen.clone();
    let scn = base(256 * KIB as u32, MIB);
    let rep = run_with(&scn, move |_, _| Timer {
        wakes: vec![
            ticks::ms(1000),
            ticks::ms(2500),
            ticks::ms(2500),
            ticks::ms(4000),
        ],
        busy: false,
        seen: s2,
        fail_after: None,
        n: 0,
    });
    rep.assert_clean();
    assert_eq!(
        *seen.borrow(),
        vec![ticks::ms(1000), ticks::ms(2500), ticks::ms(4000)]
    );
}

#[test]
fn busy_wakeups_are_detected() {
    let scn = base(256 * KIB as u32, MIB);
    let rep = run_with(&scn, |_, _| Timer {
        wakes: vec![],
        busy: true,
        seen: Rc::default(),
        fail_after: None,
        n: 0,
    });
    assert!(
        rep.violations.first().is_some_and(|v| v.contains("1 kHz")),
        "{:?}",
        rep.violations
    );
}

#[test]
fn invariant_failure_stops_the_run() {
    let scn = base(256 * KIB as u32, MIB).peers(3, PeerSpec::seeder(RATE_10MS, ticks::ms(10)));
    let rep = run_with(&scn, |_, _| Timer {
        wakes: vec![],
        busy: false,
        seen: Rc::default(),
        fail_after: Some(2),
        n: 0,
    });
    assert_eq!(rep.violation_count, 1);
    assert!(
        rep.violations[0].contains("broken on purpose")
            && rep.violations[0].contains("check_invariants")
    );
    assert!(rep.aborted.is_some());
    assert!(rep.correctness_failures().len() >= 2);
}

fn naive(depth: u32, window: u32) -> impl FnOnce(Arc<Geometry>, SchedConfig) -> NaiveScheduler {
    move |g, _| {
        NaiveScheduler::new(
            g,
            NaiveConfig {
                depth,
                window_pieces: window,
            },
        )
    }
}

fn latency_scenario() -> Scenario {
    Scenario::new("latency", 1, 256 * KIB as u32, &[64 * MIB])
        .peer(PeerSpec::seeder(4_000_000, ticks::ms(40)))
        .player(PlaySpec::player(500_000))
        .at(
            ticks::secs(1),
            Action::Open {
                player: 0,
                file: 0,
                off: 0,
            },
        )
}

#[test]
fn seek_latency_matches_hand_computation() {
    let scn = latency_scenario().duration(ticks::secs(3));
    let rep = run_with(&scn, naive(256, 8));
    rep.assert_clean();
    let s = &rep.seeks[0];
    assert!(s.initial);
    // Requests leave after the 200 µs outbox delay, reach the peer 20 ms later; the
    // first MiB is 64 blocks at 4096 µs each; 20 ms back; then piece 3 is hashed
    // (256 KiB at 500 MB/s = 525 µs).
    let expect: Tick = 200 + 20_000 + 64 * 4096 + 20_000 + 525;
    assert_eq!(s.latency, Some(expect));
    assert_eq!(s.first_byte, Some(200 + 20_000 + 16 * 4096 + 20_000 + 525));
    assert_eq!(rep.startup_stats().p50, expect);
    assert_eq!(rep.seek_stats().count, 0);
}

#[test]
fn seek_samples_and_abandoned_seeks() {
    let scn = latency_scenario()
        .at(
            ticks::secs(3),
            Action::Seek {
                player: 0,
                off: 32 * MIB,
            },
        )
        .at(
            ticks::ms(3050),
            Action::Seek {
                player: 0,
                off: 48 * MIB,
            },
        )
        .duration(ticks::secs(6));
    let rep = run_with(&scn, naive(1024, 8));
    rep.assert_clean();
    assert_eq!(rep.seeks.len(), 3);
    assert!(
        rep.seeks[1].abandoned && rep.seeks[1].latency.is_none(),
        "superseded after 50 ms"
    );
    assert!(rep.seeks[2].latency.is_some());
    assert_eq!(rep.seek_stats().count, 1);
    assert_eq!(rep.incomplete_seeks(false), 0);
    assert_eq!(rep.incomplete_seeks(true), 1);
    assert_eq!(rep.readers.opened, 3);
    assert_eq!(rep.readers.closed, 2);
}

#[test]
fn player_reads_at_bitrate_with_backpressure() {
    let scn = latency_scenario().duration(ticks::secs(21));
    let rep = run_with(&scn, naive(256, 8));
    rep.assert_clean();
    assert_eq!(rep.readers.stalls, 0);
    // Playback starts ~0.3 s after the open at 1 s and runs for ~19.7 s at 0.5 MB/s;
    // the player stays its 10 s (5 MB) buffer ahead.
    let read = rep.bytes.read_by_players as f64;
    assert!((14.5e6..15.0e6).contains(&read), "read {read}");
    // One ReaderMoved per 256 KiB piece crossed.
    let pieces = rep.bytes.read_by_players / (256 * KIB);
    assert!(
        rep.readers.moved_events.abs_diff(pieces) <= 2,
        "{} moved for {pieces} pieces",
        rep.readers.moved_events
    );
}

#[test]
fn paused_player_is_reported_paused() {
    let mut scn = latency_scenario()
        .at(ticks::secs(3), Action::Pause { player: 0 })
        .at(ticks::secs(9), Action::Resume { player: 0 })
        .duration(ticks::secs(12));
    scn.net.pause_after = ticks::secs(2);
    let rep = run_with(&scn, naive(256, 8));
    rep.assert_clean();
    assert_eq!(rep.readers.paused_events, 1);
    assert_eq!(rep.readers.stalls, 0);
}

#[test]
fn reader_waits_for_missing_piece_once() {
    let scn = Scenario::new("hole", 1, 256 * KIB as u32, &[16 * MIB])
        .peer(
            PeerSpec::seeder(4_000_000, ticks::ms(40)).holdings(Holdings::AllExcept(vec![10..12])),
        )
        .player(PlaySpec::player(500_000))
        .at(
            ticks::secs(1),
            Action::Open {
                player: 0,
                file: 0,
                off: 10 * 256 * KIB + 5,
            },
        )
        .duration(ticks::secs(4));
    let rep = run_with(&scn, naive(64, 8));
    rep.assert_clean();
    assert_eq!(rep.readers.waiting_events, 1);
    assert_eq!(rep.bytes.read_by_players, 0);
    assert_eq!(rep.readers.max_wait, ticks::secs(3));
    assert_eq!(rep.incomplete_seeks(false), 1);
}

#[test]
fn pressure_evicts_marked_pieces() {
    let scn = latency_scenario()
        .at(ticks::secs(8), Action::Pressure { slabs: 16 })
        .duration(ticks::secs(10));
    let rep = run_with(&scn, naive(256, 8));
    rep.assert_clean();
    assert_eq!(rep.commands.pressure_evictions, 4, "4 pieces of 4 slabs");
    assert_eq!(rep.bytes.evicted_unread, 0, "the oldest pieces were read");
}

#[test]
fn discover_brings_hidden_peers() {
    let scn = base(256 * KIB as u32, MIB)
        .peer(PeerSpec::seeder(RATE_10MS, ticks::ms(10)))
        .peer(PeerSpec::seeder(RATE_10MS, ticks::ms(10)).join_on_discover());
    let mut asked = false;
    let (rep, ev) = run_fn(&scn, move |ev, _, _, out| {
        if matches!(ev, Event::PeerJoined { .. }) && !asked {
            asked = true;
            out.push(Command::Discover(seedpipe_sched::Poke::Stall));
        }
    });
    rep.assert_clean();
    let joins: Vec<(Tick, Event)> = ev
        .into_iter()
        .filter(|e| matches!(e.1, Event::PeerJoined { .. }))
        .collect();
    assert_eq!(joins.len(), 2);
    assert_eq!(joins[1].0, ticks::ms(500));
}

#[test]
fn runs_are_deterministic() {
    for seed in [3, 17] {
        let a = run_with(&scenarios::random_mix(seed), naive(32, 6));
        let b = run_with(&scenarios::random_mix(seed), naive(32, 6));
        assert_eq!(a.to_json(), b.to_json());
        assert_eq!(a, b);
    }
    let a = run_with(&scenarios::random_mix(3), naive(32, 6));
    let c = run_with(&scenarios::random_mix(4), naive(32, 6));
    assert_ne!(a.to_json(), c.to_json());
}

#[test]
fn random_mix_is_clean_under_the_naive_scheduler() {
    // The naive scheduler is simple but honest; if the simulator flags it, the bug
    // is in the simulator.
    for seed in 0..12 {
        let scn = scenarios::random_mix(seed);
        let rep = run_with(&scn, naive(32, 6));
        rep.assert_clean();
        // It never bans, so a corrupt peer can starve it; otherwise it must progress.
        if scn.peers.iter().all(|p| p.corrupt == 0.0) {
            assert!(
                rep.bytes.read_by_players > 0,
                "seed {seed}: nothing read\n{}",
                rep.summary()
            );
        }
    }
}

#[test]
fn presets_build() {
    for s in [
        scenarios::seek_storm(1),
        scenarios::dup_mixed(1),
        scenarios::large_pieces_small_cap(1),
        scenarios::fifo_ignore_cancel(1),
        scenarios::zero_holders(1),
        scenarios::dead_holder(1),
    ] {
        assert!(Geometry::new(s.piece_len, &s.files).is_ok(), "{}", s.name);
        assert!(
            s.script
                .iter()
                .filter(|(_, a)| matches!(a, Action::Seek { .. }))
                .count()
                >= 1,
            "{}",
            s.name
        );
    }
    assert!(
        scenarios::seek_storm(1)
            .script
            .iter()
            .filter(|(_, a)| matches!(a, Action::Seek { .. }))
            .count()
            >= 20
    );
}

#[test]
fn seek_storm_shape_under_naive() {
    // Smoke-runs the heaviest preset end to end with the naive scheduler.
    let rep = run_with(&scenarios::seek_storm(1), naive(64, 4));
    rep.assert_clean();
    assert_eq!(rep.seek_count(), 24);
    assert!(rep.seek_stats().count > 0);
    assert!(rep.peak_held_bytes() <= rep.cap_bytes() + 2 * MIB);
}

#[test]
#[ignore = "exploration: SEEDS, CAPS (MiB) and LEGACY (0.7.0 rules) from the environment"]
fn slow_swarm_explore() {
    let list = |name: &str, default: &str| -> Vec<u64> {
        std::env::var(name)
            .unwrap_or_else(|_| default.into())
            .split(',')
            .filter_map(|v| v.trim().parse().ok())
            .collect()
    };
    for seed in list("SEEDS", "3") {
        for cap in list("CAPS", "32,106") {
            let mut scn = scenarios::slow_swarm(seed, cap * MIB);
            if std::env::var_os("LEGACY").is_some() {
                scn = scenarios::legacy(scn);
            }
            let rep = crate::run(&scn);
            eprintln!(
                "seed {seed} cap {cap:>3} MiB: stalls {:>3} stall {:>6.1} s read {:>5} MiB dup {} MiB",
                rep.readers.stalls,
                ticks::as_secs_f64(rep.readers.stall_time),
                rep.bytes.read_by_players >> 20,
                rep.bytes.dup >> 20,
            );
            if let Some(a) = &rep.aborted {
                eprintln!("  aborted: {a}");
            }
            for v in rep.violations.iter().take(3) {
                eprintln!("  violation: {v}");
            }
        }
    }
}
