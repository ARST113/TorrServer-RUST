//! Deterministic swarm simulator for the seedpipe scheduler (DESIGN §13.3).
//!
//! The simulator drives the real [`seedpipe_sched::Scheduler`] (or any [`Driver`])
//! with no async runtime, no threads and no wall clock. It plays the engine's part:
//!
//! - **Peers** ([`PeerSpec`]): upload rate, base RTT plus jitter (per-connection FIFO,
//!   so jitter never reorders a connection), request queue limit, choke policy
//!   (unchoke on interest, scripted chokes, random flapping), have-all or partial
//!   bitfields plus later `Have`s, joining and leaving, FIFO peers that ignore
//!   Cancel, corrupt peers, dead peers and peers found only through `Discover`.
//!   A peer serves its queue in order at its rate; each block arrives one-way
//!   latency after it was sent.
//! - **Engine plumbing**: an outbox per peer (a `Retract` before it is written is
//!   free; after that it becomes a Cancel), BEP 6 Reject handling, reject-on-choke,
//!   block claims against the store (duplicate and stale-generation copies are
//!   reported with `dup: true`), and the timer (`Event::Tick` at `next_wakeup`).
//! - **Hash pool** ([`HashPool`]): jobs take time proportional to their bytes and
//!   queue behind a fixed number of threads; inline tails run at the actor's rate.
//!   A piece with a block from a corrupt peer fails its hash.
//! - **Store** ([`Store`]): generations, filled blocks, allocated slabs, hash cursor,
//!   published state and eviction; it refuses every command the real store could
//!   not honor.
//! - **Players** ([`PlaySpec`]): open at an offset, read only published bytes at the
//!   playback bitrate with a bounded buffer (socket backpressure), report
//!   `ReaderMoved` on piece boundaries, `ReaderWaiting` when blocked, `ReaderPaused`
//!   after a long pause, and seek by closing and reopening streams.
//!
//! After every scheduler event the simulator calls `check_invariants` and checks the
//! store against the budget; any failure is a violation and (by default) stops the
//! run. Metric definitions are in [`report`].
//!
//! ```no_run
//! use seedpipe_testkit::{run, scenarios};
//! let rep = run(&scenarios::seek_storm(1));
//! rep.assert_clean();
//! println!("{}", rep.summary());
//! ```

// Holdings take lists of piece ranges, so a one-element list is intended.
#![allow(clippy::single_range_in_vec_init)]

pub mod budget;
pub mod check;
pub mod driver;
pub mod golden;
pub mod hash;
pub mod naive;
pub mod report;
pub mod scenarios;
pub mod sim;
pub mod spec;
pub mod store;

#[cfg(test)]
mod tests;

pub use budget::{BudgetStats, CountingBudget};
pub use check::Checks;
pub use driver::{Driver, FnDriver};
pub use hash::HashPool;
pub use naive::{NaiveConfig, NaiveScheduler};
pub use report::{LatencyStats, PeerReport, Sample, SeekSample, SimReport, TurnoverStats};
pub use sim::{run, run_with};
pub use spec::{
    Action, BurstSpec, ChokePolicy, Flap, HashConfig, Holdings, Jitter, KIB, Limits, MIB,
    NetConfig, PeerSpec, PlaySpec, Scenario, SeekStyle,
};
pub use store::Store;
