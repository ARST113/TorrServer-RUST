//! Regression (engine review): ending lingering readers must free memory, or not happen.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use seedpipe_sched::{Command, Event, MediaHints, SchedConfig, Scheduler};
use seedpipe_testkit::budget::CountingBudget;
use seedpipe_types::{BitSet, FileIdx, Geometry, PeerSlot, ReaderId, ticks};

const KIB: u64 = 1024;
const MIB: u64 = 1024 * KIB;

#[test]
fn lingering_reader_dropped_even_though_nothing_is_freed() {
    let pl = 256 * KIB;
    let geom = Arc::new(Geometry::new(pl as u32, &[64 * MIB, 64 * MIB]).unwrap());
    let np = geom.num_pieces() as usize;
    let mut s = Scheduler::new(geom.clone(), SchedConfig::default());
    let mut b = CountingBudget::new(16, 0); // 1 MiB cap, no emergency headroom
    let mut out = Vec::new();
    let mut now = ticks::secs(100);
    s.on(Event::CapChanged { bytes: MIB }, now, &mut b, &mut out);
    // Four critical blocks per unsampled peer put all four pieces in flight.
    for p in 0..16u32 {
        s.on(
            Event::PeerJoined {
                peer: PeerSlot(p),
                has: BitSet::full(np),
                fast: true,
                reqq: 250,
                origin: std::net::SocketAddr::from(([10, 0, 0, p as u8], 6881)),
            },
            now,
            &mut b,
            &mut out,
        );
        s.on(Event::Unchoked(PeerSlot(p)), now, &mut b, &mut out);
    }
    // Reader 1 fills the cap with its own partials, all but one piece.
    now += ticks::ms(1);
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
    // One reader leaves a piece of the cap to make progress with; reader 3, inside
    // reader 1's range, takes it.
    s.on(
        Event::ReaderOpen {
            id: ReaderId(3),
            file: FileIdx(0),
            pos: 2 * pl,
            end: None,
            hints: MediaHints::default(),
        },
        now,
        &mut b,
        &mut out,
    );
    assert_eq!(b.held(), b.cap(), "readers 1 and 3 fill the cap");
    // Reader 2 opens on the other file: its critical piece cannot get memory.
    now += ticks::ms(1);
    s.on(
        Event::ReaderOpen {
            id: ReaderId(2),
            file: FileIdx(1),
            pos: 64 * MIB,
            end: None,
            hints: MediaHints::default(),
        },
        now,
        &mut b,
        &mut out,
    );
    // A fresh peer with free critical room joins.
    s.on(
        Event::PeerJoined {
            peer: PeerSlot(16),
            has: BitSet::full(np),
            fast: true,
            reqq: 250,
            origin: std::net::SocketAddr::from(([10, 0, 0, 16], 6881)),
        },
        now,
        &mut b,
        &mut out,
    );
    s.on(Event::Unchoked(PeerSlot(16)), now, &mut b, &mut out);
    let held = b.held();
    // Reader 1 closes (an HTTP range request ending; a re-open usually follows).
    now += ticks::ms(1);
    out.clear();
    s.on(Event::ReaderClosed(ReaderId(1)), now, &mut b, &mut out);
    let cancels = out
        .iter()
        .filter(|c| matches!(c, Command::Cancel { .. } | Command::Retract { .. }))
        .count();
    let reqs = out
        .iter()
        .filter(|c| matches!(c, Command::Request { .. }))
        .count();
    eprintln!("requests issued in the close turn: {reqs}");
    let info = s.reader_info(ReaderId(1));
    eprintln!(
        "held before {held} after {} cancels/retracts {cancels} lingering={:?}",
        b.held(),
        info.as_ref().map(|i| i.lingering)
    );
    assert_eq!(b.held(), held, "no slab was freed by the drop");
    assert!(
        info.is_some_and(|i| i.lingering),
        "reader 1 should still linger: dropping it freed nothing \
         ({cancels} of its requests were cancelled/retracted)"
    );
}
