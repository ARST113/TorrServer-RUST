//! The connector at a peer cap (only with [`Scenario::peer_cap`]): a standby pool
//! standing in for the engine's peer book, filled slots below the cap, replacement
//! dials past it while the scheduler reports replaceable peers, and overflow
//! trimmed through [`Driver::turnover`]. Without a cap none of this runs and no
//! event is added.

use super::*;

/// The engine's redial delay for a peer dropped as slow (`SLOW_BACKOFF`).
const SLOW_BACKOFF: Tick = ticks::secs(600);
/// How long a dial to an unreachable peer waits before it gives up (the
/// engine's probe of an untried address).
const DIAL_TIMEOUT: Tick = ticks::secs(3);
/// The book's longest redial backoff after failures.
const FAIL_BACKOFF: Tick = ticks::secs(60);

impl<D: Driver> Sim<'_, D> {
    /// First connection tick one second after the last initial peer joins, so
    /// the starting set is complete before free slots are counted.
    pub(super) fn start_conn_ticks(&mut self) {
        let last_join = self
            .peers
            .iter()
            .filter(|p| !p.spec.standby && !p.spec.join_on_discover)
            .map(|p| p.spec.join_at)
            .max()
            .unwrap_or(0);
        self.push(last_join + ticks::secs(1), SimEv::ConnTick);
    }

    /// Once a second: trim one peer while over the cap, then dial standby peers
    /// into free slots, or past the cap (at most `replace_dials` over it,
    /// counting dials in flight) while some connected peer is replaceable.
    pub(super) fn conn_tick(&mut self) {
        let Some(cap) = self.scn.peer_cap else {
            return;
        };
        let over = self.connected_count() > cap;
        let mut out = Vec::new();
        let (replaceable, _) = self.driver.turnover(self.now, over, &mut out);
        for cmd in out {
            self.apply(cmd);
        }
        let busy = self.connected_count() + self.dialing;
        let want = if busy < cap {
            cap - busy
        } else {
            replaceable
                .min(self.scn.replace_dials)
                .saturating_sub(busy - cap)
        };
        for _ in 0..want {
            let Some(i) = self.next_standby() else {
                break;
            };
            self.dialing += 1;
            self.rep.dials += 1;
            if self.peers[i].spec.unreachable {
                self.push(self.now + DIAL_TIMEOUT, SimEv::DialFailed(i));
            } else {
                self.push(self.now + self.scn.net.discover_delay, SimEv::Dial(i));
            }
        }
        self.push(self.now + ticks::secs(1), SimEv::ConnTick);
    }

    fn connected_count(&self) -> usize {
        self.peers.iter().filter(|p| p.connected).count()
    }

    /// The next standby peer that may be dialed: hinted ones first (as the book
    /// orders seed and fast hints), then pool order.
    fn next_standby(&mut self) -> Option<usize> {
        let now = self.now;
        let ready = |&(i, at): &(usize, Tick)| at <= now && !self.peers[i].connected;
        let at = self
            .standby
            .iter()
            .position(|e| ready(e) && self.peers[e.0].spec.seed_hint)
            .or_else(|| self.standby.iter().position(ready))?;
        self.standby.remove(at).map(|(i, _)| i)
    }

    /// A dial timed out: the peer may be tried again after the book's backoff,
    /// and has lost its (unconfirmed) seed hint.
    pub(super) fn dial_failed(&mut self, i: usize) {
        self.dialing -= 1;
        self.peers[i].spec.seed_hint = false;
        self.standby.push_back((i, self.now + FAIL_BACKOFF));
    }

    /// A peer the scheduler disconnected goes back to the end of the pool, unless
    /// it was banned; one dropped as slow may be dialed again only after the
    /// engine's demotion (10 minutes).
    pub(super) fn back_to_pool(&mut self, i: usize, why: DropReason) {
        match why {
            DropReason::BadData => {}
            DropReason::Idle | DropReason::Replaced => self.standby.push_back((i, self.now)),
            DropReason::Slow => {
                self.rep.slow_drop_times.push(self.now);
                self.standby.push_back((i, self.now + SLOW_BACKOFF));
            }
        }
    }
}
