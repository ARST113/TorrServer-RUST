//! What the simulator drives: the real scheduler, or a test double.

use seedpipe_sched::{BurstDemand, Command, Event, SchedStats, Scheduler, Violation};
use seedpipe_types::{ReaderId, SlabBudget, Tick};

use crate::report::TurnoverStats;

/// The scheduler's public surface as the simulator uses it.
pub trait Driver {
    fn on(&mut self, ev: Event, now: Tick, budget: &mut dyn SlabBudget, out: &mut Vec<Command>);
    fn next_wakeup(&self) -> Option<Tick>;
    fn check_invariants(&self, budget: &dyn SlabBudget) -> Result<(), Violation>;
    fn stats(&self) -> SchedStats {
        SchedStats::default()
    }
    /// The connector's view, asked once a second only when the scenario has a
    /// [`crate::Scenario::peer_cap`]: how many connected peers a fresh one would
    /// likely beat, and, with `drop`, whether one of them was disconnected (its
    /// `Disconnect` goes to `out`). The default never replaces anyone.
    fn turnover(&mut self, _now: Tick, _drop: bool, _out: &mut Vec<Command>) -> (usize, bool) {
        (0, false)
    }
    /// Fast-seeder counters for the report; zero for drivers without them.
    fn turnover_stats(&self) -> TurnoverStats {
        TurnoverStats::default()
    }
    /// What the readers ask of a cache burst (only with [`crate::Scenario::burst`]);
    /// the default asks for nothing.
    fn burst_demand(&self) -> BurstDemand {
        BurstDemand::NONE
    }
    /// Bytes of readahead the scheduler plans for reader `id` (a prebuffer's
    /// window); None when it does not say.
    fn reader_window(&self, _id: ReaderId) -> Option<u64> {
        None
    }
}

impl Driver for Scheduler {
    fn on(&mut self, ev: Event, now: Tick, budget: &mut dyn SlabBudget, out: &mut Vec<Command>) {
        Scheduler::on(self, ev, now, budget, out);
    }
    fn next_wakeup(&self) -> Option<Tick> {
        Scheduler::next_wakeup(self)
    }
    fn check_invariants(&self, budget: &dyn SlabBudget) -> Result<(), Violation> {
        Scheduler::check_invariants(self, budget)
    }
    fn stats(&self) -> SchedStats {
        Scheduler::stats(self).clone()
    }
    fn turnover(&mut self, now: Tick, drop: bool, out: &mut Vec<Command>) -> (usize, bool) {
        let replaceable = self.replaceable(now);
        (
            replaceable,
            drop && self.drop_worst_peers(1, true, now, out) == 1,
        )
    }
    fn burst_demand(&self) -> BurstDemand {
        Scheduler::burst_demand(self)
    }
    fn reader_window(&self, id: ReaderId) -> Option<u64> {
        self.reader_info(id).map(|i| i.readahead_bytes)
    }
    fn turnover_stats(&self) -> TurnoverStats {
        let st = Scheduler::stats(self);
        TurnoverStats {
            slow_drops: st.slow_drops,
            rescue_retracts: st.rescue_retracts,
            rescue_dups: st.rescue_dups,
        }
    }
}

/// A driver made of a closure, for unit tests of the simulator itself. It has no
/// timers and no invariants of its own.
pub struct FnDriver<F>(pub F);

impl<F> Driver for FnDriver<F>
where
    F: FnMut(&Event, Tick, &mut dyn SlabBudget, &mut Vec<Command>),
{
    fn on(&mut self, ev: Event, now: Tick, budget: &mut dyn SlabBudget, out: &mut Vec<Command>) {
        (self.0)(&ev, now, budget, out);
    }
    fn next_wakeup(&self) -> Option<Tick> {
        None
    }
    fn check_invariants(&self, _budget: &dyn SlabBudget) -> Result<(), Violation> {
        Ok(())
    }
}
