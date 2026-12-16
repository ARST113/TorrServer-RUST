//! The discrete-event loop: virtual clock, timed event queue, simulated peers, hash
//! pool, store and players around one scheduler.
//!
//! Everything runs on one thread with integer µs time, and every random choice comes
//! from RNGs seeded by the scenario seed, so a run is a pure function of its
//! [`Scenario`] (and the scheduler's code).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BinaryHeap, VecDeque};
use std::sync::Arc;

use rand::rngs::SmallRng;
use rand::{Rng, RngExt, SeedableRng};
use seedpipe_sched::{
    BufferAsk, Burst, Command, DropReason, Event, MediaHints, SchedConfig, SchedStats, Scheduler,
    StreamError,
};
use seedpipe_types::{
    BitSet, BlockKey, FileIdx, Gen, Geometry, PeerSlot, PieceIdx, ReaderId, SLAB_LEN, Tick, ticks,
};

use crate::budget::CountingBudget;
use crate::driver::Driver;
use crate::hash::{self, HashPool};
use crate::report::{
    ByteStats, CommandStats, FailRecord, MemoryStats, PeerReport, ReaderStats, Sample, SeekSample,
    SimReport, TurnoverStats,
};
use crate::spec::{Action, Holdings, Jitter, PeerSpec, PlaySpec, Scenario, SeekStyle};
use crate::store::{Claim, HashJob, PieceState, Store};

mod network;
mod peer_cap;
mod readers;

/// Run a scenario against the real scheduler.
pub fn run(scn: &Scenario) -> SimReport {
    run_with(scn, Scheduler::new)
}

/// Run a scenario against any [`Driver`] built by `make`.
pub fn run_with<D: Driver>(
    scn: &Scenario,
    make: impl FnOnce(Arc<Geometry>, SchedConfig) -> D,
) -> SimReport {
    let geom = match Geometry::new(scn.piece_len, &scn.files) {
        Ok(g) => Arc::new(g),
        Err(e) => {
            let mut rep = empty_report(scn, 0, 0);
            rep.aborted = Some(format!("invalid torrent geometry: {e}"));
            return rep;
        }
    };
    let mut cfg = scn.sched.clone();
    cfg.cap_bytes = scn.cap_bytes;
    let driver = make(geom.clone(), cfg);
    let mut sim = Sim::new(scn, geom, driver);
    sim.run();
    sim.finish()
}

fn empty_report(scn: &Scenario, cap: u32, emergency: u32) -> SimReport {
    SimReport {
        scenario: scn.name.clone(),
        seed: scn.seed,
        sim_end: 0,
        events: 0,
        sched_events: 0,
        ticks: 0,
        aborted: None,
        violations: Vec::new(),
        violation_count: 0,
        seeks: Vec::new(),
        bytes: ByteStats::default(),
        memory: MemoryStats {
            cap_slabs: cap,
            emergency_slabs: emergency,
            peak_cap_slabs: cap,
            final_cap_slabs: cap,
            ..MemoryStats::default()
        },
        readers: ReaderStats::default(),
        commands: CommandStats::default(),
        peers: Vec::new(),
        fails: Vec::new(),
        escalations: BTreeMap::new(),
        sched: SchedStats::default(),
        budget: Default::default(),
        hash_max_queue_wait: 0,
        turnover: TurnoverStats::default(),
        timeline: Vec::new(),
        dials: 0,
        slow_drop_times: Vec::new(),
    }
}

/// SplitMix64 step: derives independent RNG seeds from (scenario seed, stream).
pub fn mix_seed(seed: u64, stream: u64) -> u64 {
    let mut z = seed
        ^ stream
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            .wrapping_add(0xD1B5_4A32_D192_ED03);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The pieces a peer starts with.
pub fn holdings_bits(h: &Holdings, n: usize, rng: &mut impl Rng) -> BitSet {
    match h {
        Holdings::All => BitSet::full(n),
        Holdings::Nothing => BitSet::new(n),
        Holdings::Fraction(f) => {
            let mut b = BitSet::new(n);
            for i in 0..n {
                if rng.random::<f64>() < *f {
                    b.set(i, true);
                }
            }
            b
        }
        Holdings::Pieces(rs) => {
            let mut b = BitSet::new(n);
            for r in rs {
                b.set_range(r.start as usize..r.end as usize, true);
            }
            b
        }
        Holdings::AllExcept(rs) => {
            let mut b = BitSet::full(n);
            for r in rs {
                b.set_range(r.start as usize..r.end as usize, false);
            }
            b
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Up {
    Request(BlockKey),
    Cancel(BlockKey),
    Interest(bool),
}

#[derive(Clone, Copy, Debug)]
enum Down {
    Block { key: BlockKey, corrupt: bool },
    Reject(BlockKey),
    Choke(bool),
    Have(u32),
}

#[derive(Debug)]
enum SimEv {
    Action(usize),
    Wakeup,
    Flush(usize),
    Up {
        peer: usize,
        conn: u32,
        msg: Up,
    },
    Down {
        peer: usize,
        conn: u32,
        msg: Down,
        /// Already through the shared downlink (`NetConfig::downlink`).
        linked: bool,
    },
    ServeDone {
        peer: usize,
        conn: u32,
    },
    Join(usize),
    Leave(usize),
    RemoteChoke {
        peer: usize,
        conn: u32,
        choke: bool,
        flap: bool,
    },
    HashDone(usize),
    ReaderTick {
        player: usize,
        epoch: u32,
    },
    /// A player's prebuffer checks whether it is ready.
    WarmTick {
        player: usize,
        epoch: u32,
    },
    Reopen {
        player: usize,
        pos: u64,
        /// Bytes the new stream reads (`PlaySpec::range` for a retry).
        len: Option<u64>,
    },
    /// The connector's once-a-second pass (only with a peer cap).
    ConnTick,
    /// A dial from the standby pool completes.
    Dial(usize),
    /// A dial to an unreachable standby peer times out.
    DialFailed(usize),
    /// The cache burst controller's tick (only with a burst).
    BurstTick,
}

struct Timed {
    at: Tick,
    seq: u64,
    ev: SimEv,
}

impl PartialEq for Timed {
    fn eq(&self, o: &Self) -> bool {
        self.at == o.at && self.seq == o.seq
    }
}
impl Eq for Timed {}
impl PartialOrd for Timed {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Timed {
    // Reversed: BinaryHeap is a max-heap, we want the earliest (then lowest seq).
    fn cmp(&self, o: &Self) -> Ordering {
        o.at.cmp(&self.at).then(o.seq.cmp(&self.seq))
    }
}

/// A request the engine wrote to the socket and has not seen answered.
#[derive(Clone, Copy, Debug)]
struct Wire {
    generation: Gen,
    cancelled: bool,
}

struct Peer {
    spec: PeerSpec,
    slot: PeerSlot,
    rng: SmallRng,
    connected: bool,
    conn: u32,
    discovered: bool,
    joined_at: Tick,
    // Remote side.
    r_has: BitSet,
    r_choking: bool,
    /// Scripted choke: holds until a scripted unchoke.
    r_forced: bool,
    r_interested: bool,
    r_queue: VecDeque<BlockKey>,
    r_serving: Option<BlockKey>,
    /// Control messages queued behind the block being transmitted.
    r_after_block: Vec<Down>,
    r_rate: u64,
    up_last: Tick,
    down_last: Tick,
    /// Delivery time of this connection's last message through the shared
    /// downlink: later messages may not overtake it.
    link_hold: Tick,
    // Engine side.
    l_has: BitSet,
    l_choked: bool,
    l_outbox: Vec<(BlockKey, Gen)>,
    l_flush_armed: bool,
    l_wire: BTreeMap<BlockKey, VecDeque<Wire>>,
}

struct Reader {
    rid: ReaderId,
    start: u64,
    end: u64,
    pos: u64,
    played: u64,
    carry: u128,
    playing: bool,
    last_tick: Tick,
    opened_at: Tick,
    waiting: Option<u32>,
    waiting_since: Option<Tick>,
    last_poll: Tick,
    paused_sent: bool,
    moved_piece: u32,
    moved_at: Tick,
    stalled_since: Option<Tick>,
    sample: usize,
    /// When the user pressed Play for this stream, if it is a scripted open
    /// (its playback start is recorded in `ReaderStats::play_starts`).
    pressed_at: Option<Tick>,
    /// When playback started.
    play_at: Option<Tick>,
    /// The stall in progress began within a minute of `play_at`.
    stall_early: bool,
}

/// A prebuffer warming a player's stream before it opens
/// (`PlaySpec::prebuffer`).
struct Warm {
    rid: ReaderId,
    file: u32,
    pos: u64,
    len: Option<u64>,
    initial: bool,
    opened_at: Tick,
    /// Download rate, smoothed as the engine's health sweep does (1 s
    /// samples, τ = 5 s; 0 before the first bytes).
    dl: f64,
    dl_started: bool,
    sample_at: Tick,
    sample_bytes: u64,
    /// The target last sent to the scheduler.
    sent: u64,
}

struct Player {
    spec: PlaySpec,
    file: u32,
    epoch: u32,
    cur: Option<Reader>,
    user_paused: bool,
    opened_once: bool,
    /// Next entry of `PlaySpec::chain` to open.
    chain_next: usize,
    warm: Option<Warm>,
}

struct Sim<'a, D: Driver> {
    scn: &'a Scenario,
    geom: Arc<Geometry>,
    driver: D,
    budget: CountingBudget,
    store: Store,
    pool: HashPool,
    jobs: Vec<Option<HashJob>>,
    now: Tick,
    seq: u64,
    heap: BinaryHeap<Timed>,
    pending: VecDeque<Event>,
    out: Vec<Command>,
    delivering: bool,
    armed: Option<Tick>,
    last_tick_at: Option<Tick>,
    fast_ticks: u32,
    peers: Vec<Peer>,
    players: Vec<Player>,
    next_reader: u64,
    /// Per seek sample: (piece holding the position, pieces covering the seek unit).
    sample_need: Vec<(PieceIdx, std::ops::Range<u32>)>,
    pending_samples: Vec<usize>,
    rep: SimReport,
    stop: bool,
    /// Time of the next once-a-second [`Sample`].
    next_sample: Tick,
    /// Standby peers (the engine's peer book) with the time each may be dialed.
    standby: VecDeque<(usize, Tick)>,
    /// Dials from the pool still in flight.
    dialing: usize,
    /// The cache burst policy, with [`Scenario::burst`].
    burst: Option<Burst>,
    /// When the shared downlink (`NetConfig::downlink`) is free again.
    link_free: Tick,
}

impl<'a, D: Driver> Sim<'a, D> {
    fn new(scn: &'a Scenario, geom: Arc<Geometry>, driver: D) -> Self {
        let budget = CountingBudget::for_bytes(scn.cap_bytes, scn.piece_len);
        let n = geom.num_pieces() as usize;
        let mut world = SmallRng::seed_from_u64(mix_seed(scn.seed, 1));
        let peers: Vec<Peer> = scn
            .peers
            .iter()
            .enumerate()
            .map(|(i, spec)| {
                let r_has = holdings_bits(&spec.holdings, n, &mut world);
                Peer {
                    spec: spec.clone(),
                    slot: PeerSlot(i as u32),
                    rng: SmallRng::seed_from_u64(mix_seed(scn.seed, 1000 + i as u64)),
                    connected: false,
                    conn: 0,
                    discovered: false,
                    joined_at: 0,
                    l_has: BitSet::new(n),
                    r_has,
                    r_choking: true,
                    r_forced: false,
                    r_interested: false,
                    r_queue: VecDeque::new(),
                    r_serving: None,
                    r_after_block: Vec::new(),
                    r_rate: spec.rate,
                    up_last: 0,
                    down_last: 0,
                    link_hold: 0,
                    l_choked: true,
                    l_outbox: Vec::new(),
                    l_flush_armed: false,
                    l_wire: BTreeMap::new(),
                }
            })
            .collect();
        let players = scn
            .players
            .iter()
            .map(|spec| Player {
                spec: spec.clone(),
                file: 0,
                epoch: 0,
                cur: None,
                user_paused: false,
                opened_once: false,
                chain_next: 0,
                warm: None,
            })
            .collect();
        let mut rep = empty_report(scn, budget.cap(), budget.emergency());
        rep.peers = peers
            .iter()
            .map(|p| PeerReport {
                slot: p.slot,
                joins: 0,
                requests_received: 0,
                blocks_sent: 0,
                bytes_sent: 0,
                cancels_received: 0,
                cancels_honored: 0,
                rejects_sent: 0,
                refused: 0,
                queue_overflow: 0,
                strikes: 0,
                disconnected: None,
                rate: p.spec.rate,
                seed: p.r_has.all(),
                last_join: None,
                connected_time: 0,
            })
            .collect();
        Self {
            scn,
            store: Store::new(geom.clone()),
            geom,
            driver,
            budget,
            pool: HashPool::new(&scn.hash),
            jobs: Vec::new(),
            now: 0,
            seq: 0,
            heap: BinaryHeap::new(),
            pending: VecDeque::new(),
            out: Vec::new(),
            delivering: false,
            armed: None,
            last_tick_at: None,
            fast_ticks: 0,
            peers,
            players,
            next_reader: 1,
            sample_need: Vec::new(),
            pending_samples: Vec::new(),
            rep,
            stop: false,
            next_sample: 0,
            standby: VecDeque::new(),
            dialing: 0,
            burst: scn.burst.as_ref().map(|b| {
                let mut burst = Burst::new(b.cfg.clone(), scn.cap_bytes);
                burst.set_limit(b.limit);
                burst
            }),
            link_free: 0,
        }
    }

    fn push(&mut self, at: Tick, ev: SimEv) {
        self.seq += 1;
        self.heap.push(Timed {
            at,
            seq: self.seq,
            ev,
        });
    }

    fn violation(&mut self, msg: String) {
        self.rep.violation_count += 1;
        if self.rep.violations.len() < 50 {
            self.rep
                .violations
                .push(format!("t={:.6}s {msg}", self.now as f64 / 1e6));
        }
        if self.scn.limits.strict {
            self.stop = true;
        }
    }

    fn run(&mut self) {
        let capped = self.scn.peer_cap.is_some();
        for i in 0..self.peers.len() {
            let spec = &self.peers[i].spec;
            let (join_at, leave_at, on_discover) =
                (spec.join_at, spec.leave_at, spec.join_on_discover);
            if capped && spec.standby {
                self.standby.push_back((i, 0));
            } else if !on_discover {
                self.push(join_at, SimEv::Join(i));
            }
            if let Some(t) = leave_at {
                self.push(t, SimEv::Leave(i));
            }
        }
        for k in 0..self.scn.script.len() {
            let t = self.scn.script[k].0;
            self.push(t, SimEv::Action(k));
        }
        if capped {
            self.start_conn_ticks();
        }
        if let Some(b) = &self.scn.burst {
            self.push(b.every, SimEv::BurstTick);
        }
        self.arm_wakeup();
        while let Some(t) = self.heap.pop() {
            if t.at > self.scn.duration {
                self.now = self.scn.duration;
                break;
            }
            self.sample_until(t.at);
            self.now = t.at;
            self.rep.events += 1;
            self.handle(t.ev);
            if self.stop {
                break;
            }
            self.arm_wakeup();
            if self.rep.events >= self.scn.limits.max_events {
                self.rep.aborted = Some(format!(
                    "event limit {} reached",
                    self.scn.limits.max_events
                ));
                break;
            }
        }
        if self.stop && self.rep.aborted.is_none() {
            self.rep.aborted = Some("stopped at the first violation".into());
        }
    }

    fn finish(mut self) -> SimReport {
        let now = self.now;
        self.sample_until(now);
        for (i, p) in self.peers.iter().enumerate() {
            if p.connected {
                self.rep.peers[i].connected_time += now - p.joined_at;
            }
        }
        for pl in &self.players {
            if let Some(r) = &pl.cur {
                if let Some(s) = r.stalled_since {
                    self.rep.readers.stall_time += now - s;
                    if r.stall_early {
                        self.rep.readers.early_stall_time += now - s;
                    }
                }
                if let Some(s) = r.waiting_since {
                    self.rep.readers.max_wait = self.rep.readers.max_wait.max(now - s);
                    self.rep.readers.waits.push((s, now - s));
                }
            }
        }
        self.rep.sim_end = now;
        self.rep.memory.peak_held_slabs = self.budget.stats().peak_held;
        self.rep.memory.peak_store_slabs = self.store.peak_slabs;
        self.rep.memory.peak_partials = self.store.peak_partials;
        self.rep.memory.final_held_slabs = self.budget.held();
        self.rep.memory.peak_cap_slabs = self.budget.stats().peak_cap;
        self.rep.memory.final_cap_slabs = self.budget.cap();
        self.rep.budget = self.budget.stats().clone();
        self.rep.sched = self.driver.stats();
        self.rep.hash_max_queue_wait = self.pool.max_queue_wait;
        self.rep.turnover = self.driver.turnover_stats();
        self.rep
    }

    /// Record a [`Sample`] at every whole second up to `t`. Nothing changes between
    /// events, so the state before the event at `t` is the state at each sample
    /// time; sampling adds no events and cannot change the run.
    fn sample_until(&mut self, t: Tick) {
        while self.next_sample <= t {
            let sample = Sample {
                at: self.next_sample,
                read: self.rep.bytes.read_by_players,
                connected: self.peers.iter().filter(|p| p.connected).count() as u32,
                verified_ahead: self.verified_ahead(),
                partials: self.store.partials(),
                cap_slabs: self.budget.cap(),
                held_slabs: self.budget.held(),
            };
            self.rep.timeline.push(sample);
            self.next_sample += ticks::secs(1);
        }
    }

    /// Published bytes past the piece the slowest open reader is in.
    fn verified_ahead(&self) -> u64 {
        let slowest = self
            .players
            .iter()
            .filter_map(|p| p.cur.as_ref())
            .filter(|r| r.pos < r.end)
            .map(|r| r.pos)
            .min();
        slowest
            .and_then(|pos| self.geom.piece_at(pos))
            .map_or(0, |p| self.store.published_bytes_after(p))
    }

    // ---- scheduler plumbing -------------------------------------------------------

    fn arm_wakeup(&mut self) {
        let Some(mut w) = self.driver.next_wakeup() else {
            return;
        };
        if w <= self.now {
            // Due now; but if we just ticked at `now`, move on by 1 µs so a scheduler
            // that keeps asking for "now" cannot freeze virtual time.
            w = if self.last_tick_at == Some(self.now) {
                self.now + 1
            } else {
                self.now
            };
        }
        if self.armed.is_some_and(|a| a <= w) {
            return;
        }
        self.armed = Some(w);
        self.push(w, SimEv::Wakeup);
    }

    fn deliver(&mut self, ev: Event) {
        self.pending.push_back(ev);
        if self.delivering {
            return;
        }
        self.delivering = true;
        while let Some(ev) = self.pending.pop_front() {
            let dbg = ev.clone();
            let mut out = std::mem::take(&mut self.out);
            out.clear();
            self.driver.on(ev, self.now, &mut self.budget, &mut out);
            for cmd in out.drain(..) {
                self.apply(cmd);
            }
            self.out = out;
            self.after_sched_event(&dbg);
            if self.stop {
                self.pending.clear();
                break;
            }
        }
        self.delivering = false;
    }

    fn after_sched_event(&mut self, ev: &Event) {
        self.rep.sched_events += 1;
        let every = self.scn.limits.check_every as u64;
        if every > 0
            && self.rep.sched_events.is_multiple_of(every)
            && let Err(v) = self.driver.check_invariants(&self.budget)
        {
            self.violation(format!("check_invariants after {ev:?}: {v}"));
        }
        if self.store.slabs_held() > self.budget.held() {
            let (s, h) = (self.store.slabs_held(), self.budget.held());
            self.violation(format!("store holds {s} slabs but only {h} are reserved (request without reservation) after {ev:?}"));
        }
    }

    // ---- event dispatch -----------------------------------------------------------

    fn handle(&mut self, ev: SimEv) {
        match ev {
            SimEv::Action(k) => {
                let a = self.scn.script[k].1.clone();
                self.action(a);
            }
            SimEv::Wakeup => {
                if self.armed == Some(self.now) {
                    self.armed = None;
                }
                if self.driver.next_wakeup().is_some_and(|w| w <= self.now) {
                    match self.last_tick_at {
                        Some(last) if self.now - last < 1000 => self.fast_ticks += 1,
                        _ => self.fast_ticks = 0,
                    }
                    if self.fast_ticks > 100_000 {
                        self.violation(
                            "scheduler asked for wakeups faster than 1 kHz for 100k ticks in a row"
                                .into(),
                        );
                    }
                    self.last_tick_at = Some(self.now);
                    self.rep.ticks += 1;
                    self.deliver(Event::Tick);
                }
            }
            SimEv::Flush(i) => self.flush(i),
            SimEv::Up { peer, conn, msg } => {
                if self.live(peer, conn) {
                    self.remote_recv(peer, msg);
                }
            }
            SimEv::Down {
                peer,
                conn,
                msg,
                linked,
            } => {
                if !self.live(peer, conn) {
                    return;
                }
                if !linked && let Some(rate) = self.scn.net.downlink {
                    // Through the shared downlink in arrival order; a block
                    // takes its transmission time, and a connection's messages
                    // keep their order.
                    let mut at = self.now.max(self.peers[peer].link_hold);
                    if let Down::Block { key, .. } = &msg {
                        let size = self.geom.block_size(*key) as u64;
                        self.link_free = at.max(self.link_free) + hash::duration(size, rate);
                        at = self.link_free;
                    }
                    self.peers[peer].link_hold = at;
                    if at > self.now {
                        self.push(
                            at,
                            SimEv::Down {
                                peer,
                                conn,
                                msg,
                                linked: true,
                            },
                        );
                        return;
                    }
                }
                self.local_recv(peer, msg);
            }
            SimEv::ServeDone { peer, conn } => {
                if self.live(peer, conn) {
                    self.serve_done(peer);
                }
            }
            SimEv::Join(i) => self.join(i),
            SimEv::Leave(i) => {
                if self.peers[i].connected {
                    self.drop_peer(i);
                    let slot = self.peers[i].slot;
                    self.deliver(Event::PeerLeft(slot));
                    if let Some(d) = self.peers[i].spec.rejoin_after {
                        self.push(self.now + d, SimEv::Join(i));
                    }
                }
            }
            SimEv::RemoteChoke {
                peer,
                conn,
                choke,
                flap,
            } => {
                if self.live(peer, conn) && !(flap && self.peers[peer].r_forced) {
                    self.remote_choke(peer, choke, flap);
                }
            }
            SimEv::HashDone(id) => {
                let Some(job) = self.jobs.get_mut(id).and_then(Option::take) else {
                    return;
                };
                self.store.hash_done(&job);
                self.deliver(Event::HashProgress {
                    piece: job.piece,
                    generation: job.generation,
                    upto: job.to,
                    verdict: job.verdict,
                });
            }
            SimEv::ReaderTick { player, epoch } => {
                if self.players[player].epoch != epoch || self.players[player].cur.is_none() {
                    return;
                }
                self.step_reader(player);
                if self.players[player].epoch == epoch && self.players[player].cur.is_some() {
                    self.push(
                        self.now + self.scn.net.reader_quantum.max(1),
                        SimEv::ReaderTick { player, epoch },
                    );
                }
            }
            SimEv::WarmTick { player, epoch } => {
                if self.players[player].epoch == epoch && self.players[player].warm.is_some() {
                    self.step_warm(player);
                    if self.players[player].epoch == epoch && self.players[player].warm.is_some() {
                        self.push(self.now + ticks::ms(250), SimEv::WarmTick { player, epoch });
                    }
                }
            }
            SimEv::Reopen { player, pos, len } => {
                if self.players[player].cur.is_none() {
                    let file = self.players[player].file;
                    self.open_reader(player, file, pos, len, false);
                }
            }
            SimEv::ConnTick => self.conn_tick(),
            SimEv::Dial(i) => {
                self.dialing -= 1;
                self.join(i);
            }
            SimEv::DialFailed(i) => self.dial_failed(i),
            SimEv::BurstTick => {
                self.burst_tick();
                if let Some(b) = &self.scn.burst {
                    self.push(self.now + b.every, SimEv::BurstTick);
                }
            }
        }
    }

    fn live(&self, peer: usize, conn: u32) -> bool {
        let p = &self.peers[peer];
        p.connected && p.conn == conn
    }

    fn player_index(&mut self, player: u32) -> Option<usize> {
        if (player as usize) < self.players.len() {
            Some(player as usize)
        } else {
            self.violation(format!(
                "script refers to player {player}, which does not exist"
            ));
            None
        }
    }

    fn peer_index(&mut self, peer: u32) -> Option<usize> {
        if (peer as usize) < self.peers.len() {
            Some(peer as usize)
        } else {
            self.violation(format!(
                "script refers to peer {peer}, which does not exist"
            ));
            None
        }
    }

    fn action(&mut self, a: Action) {
        match a {
            Action::Open { player, file, off } => {
                let Some(pi) = self.player_index(player) else {
                    return;
                };
                let Some(span) = self.geom.file_span(FileIdx(file)) else {
                    self.violation(format!("script opens file {file}, which does not exist"));
                    return;
                };
                self.close_reader(pi);
                self.cancel_warm(pi);
                self.players[pi].file = file;
                let initial = !self.players[pi].opened_once;
                let len = self.players[pi].spec.range;
                if self.players[pi].spec.prebuffer.is_some() {
                    self.start_warm(pi, file, span.start + off, len, initial);
                } else {
                    self.open_reader(pi, file, span.start + off, len, initial);
                    if let Some(r) = self.players[pi].cur.as_mut() {
                        r.pressed_at = Some(self.now);
                    }
                }
            }
            Action::Seek { player, off } => {
                let Some(pi) = self.player_index(player) else {
                    return;
                };
                let file = self.players[pi].file;
                let Some(span) = self.geom.file_span(FileIdx(file)) else {
                    return;
                };
                let pos = span.start + off;
                self.cancel_warm(pi);
                let initial = !self.players[pi].opened_once;
                let len = self.players[pi].spec.range;
                match self.players[pi].spec.seek_style {
                    SeekStyle::CloseThenOpen => {
                        self.close_reader(pi);
                        self.open_reader(pi, file, pos, len, initial);
                    }
                    SeekStyle::OpenThenClose => {
                        let old = self.players[pi].cur.take();
                        self.open_reader(pi, file, pos, len, initial);
                        if let Some(r) = old {
                            self.retire_reader(r);
                        }
                    }
                }
            }
            Action::Pause { player } => {
                if let Some(pi) = self.player_index(player) {
                    self.players[pi].user_paused = true;
                }
            }
            Action::Resume { player } => {
                if let Some(pi) = self.player_index(player) {
                    self.players[pi].user_paused = false;
                }
            }
            Action::Close { player } => {
                if let Some(pi) = self.player_index(player) {
                    self.close_reader(pi);
                }
            }
            Action::PeerJoin(p) => {
                if let Some(i) = self.peer_index(p) {
                    self.join(i);
                }
            }
            Action::PeerLeave(p) => {
                if let Some(i) = self.peer_index(p) {
                    self.handle(SimEv::Leave(i));
                }
            }
            Action::Choke(p) => {
                if let Some(i) = self.peer_index(p) {
                    self.peers[i].r_forced = true;
                    if self.peers[i].connected {
                        self.remote_choke(i, true, false);
                    }
                }
            }
            Action::Unchoke(p) => {
                if let Some(i) = self.peer_index(p) {
                    self.peers[i].r_forced = false;
                    if self.peers[i].connected {
                        self.remote_choke(i, false, false);
                    }
                }
            }
            Action::SetRate { peer, rate } => {
                if let Some(i) = self.peer_index(peer) {
                    self.peers[i].r_rate = rate;
                    if self.peers[i].connected {
                        self.try_serve(i);
                    }
                }
            }
            Action::Have { peer, piece } => {
                if let Some(i) = self.peer_index(peer) {
                    self.peers[i].r_has.set(piece as usize, true);
                    if self.peers[i].connected {
                        self.send_down(i, Down::Have(piece));
                    }
                }
            }
            Action::Pressure { slabs } => self.pressure(slabs),
            Action::BurstLimit { bytes } => match &mut self.burst {
                Some(b) => {
                    b.set_limit(bytes);
                    // The engine acts on a new allowance at once.
                    self.burst_tick();
                }
                None => self.violation("BurstLimit without a burst".into()),
            },
        }
    }

    /// Another torrent (or a burst shrink) needs memory: evict up to `slabs` of
    /// evictable pieces, oldest first, and report `Evicted` for each. The
    /// scheduler acts on each `Evicted` at once and may evict or reset a later
    /// victim itself: a victim that is no longer an evictable published piece
    /// is skipped (evicting it again was a harness error, not the
    /// scheduler's).
    fn pressure(&mut self, slabs: u32) {
        let protected: Vec<PieceIdx> = self.reader_pieces();
        let victims = self
            .store
            .pressure_victims(slabs, |p| protected.contains(&p));
        for v in victims {
            if !self.store.evictable_published(v) {
                continue;
            }
            match self.store.evict(v) {
                Ok(read) => {
                    if !read {
                        self.rep.bytes.evicted_unread += self.geom.piece_size(v) as u64;
                    }
                    self.rep.commands.pressure_evictions += 1;
                    self.deliver(Event::Evicted(v));
                }
                Err(e) => self.violation(e),
            }
        }
    }

    /// One tick of the cache burst, as the engine's controller runs it on its
    /// pool: grow the cap at once, or free evictable memory and lower the cap
    /// only as far as the slabs still held allow (the next tick goes on).
    fn burst_tick(&mut self) {
        let Some(burst) = &mut self.burst else {
            return;
        };
        let slab = SLAB_LEN as u64;
        let cap = self.budget.cap() as u64 * slab;
        let held = self.budget.held() as u64 * slab;
        let want = burst.tick(self.now, self.driver.burst_demand(), cap, held);
        if want == cap {
            return;
        }
        if want < cap {
            let over = (held / slab).saturating_sub(want / slab);
            if over > 0 {
                self.pressure(over as u32);
            }
        }
        let held = self.budget.held() as u64 * slab;
        let new = if want > cap { want } else { want.max(held) };
        if new != cap {
            self.budget.set_cap((new / slab) as u32);
            self.deliver(Event::CapChanged { bytes: new });
        }
    }

    /// Pieces that open readers are positioned in.
    fn reader_pieces(&self) -> Vec<PieceIdx> {
        self.players
            .iter()
            .filter_map(|p| p.cur.as_ref())
            .filter(|r| r.pos < r.end)
            .filter_map(|r| self.geom.piece_at(r.pos))
            .collect()
    }

    // ---- commands -----------------------------------------------------------------

    fn connected_peer(&self, peer: PeerSlot) -> Option<usize> {
        let i = peer.0 as usize;
        self.peers.get(i).filter(|p| p.connected).map(|_| i)
    }

    fn apply(&mut self, cmd: Command) {
        match cmd {
            Command::Request {
                peer,
                key,
                generation,
                critical,
            } => {
                self.rep.commands.requests += 1;
                if critical {
                    self.rep.commands.critical_requests += 1;
                }
                let Some(i) = self.connected_peer(peer) else {
                    self.violation(format!(
                        "Request {key} to peer {} that is not connected",
                        peer.0
                    ));
                    return;
                };
                let p = &self.peers[i];
                if !p.l_has.get(key.piece.usize()) {
                    self.violation(format!(
                        "I7: Request {key} to peer {} that does not have the piece",
                        peer.0
                    ));
                    return;
                }
                let on_wire = p
                    .l_wire
                    .get(&key)
                    .is_some_and(|q| q.iter().any(|w| !w.cancelled));
                if on_wire || p.l_outbox.iter().any(|(k, _)| *k == key) {
                    self.violation(format!(
                        "I7: block {key} requested twice from peer {}",
                        peer.0
                    ));
                    return;
                }
                if p.l_choked {
                    self.rep.commands.requests_while_choked += 1;
                }
                if let Err(e) = self.store.note_request(key, generation) {
                    self.violation(e);
                    return;
                }
                let p = &mut self.peers[i];
                p.l_outbox.push((key, generation));
                if !p.l_flush_armed {
                    p.l_flush_armed = true;
                    let at = self.now + self.scn.net.outbox_delay;
                    self.push(at, SimEv::Flush(i));
                }
            }
            Command::Retract { peer, key } => {
                let Some(i) = self.connected_peer(peer) else {
                    self.rep.commands.retract_unknown += 1;
                    return;
                };
                let p = &mut self.peers[i];
                if let Some(at) = p.l_outbox.iter().position(|(k, _)| *k == key) {
                    p.l_outbox.remove(at);
                    self.rep.commands.retract_free += 1;
                } else if self.cancel_on_wire(i, key) {
                    self.rep.commands.retract_late += 1;
                } else {
                    self.rep.commands.retract_unknown += 1;
                }
            }
            Command::Cancel { peer, key } => {
                let Some(i) = self.connected_peer(peer) else {
                    self.rep.commands.cancel_unknown += 1;
                    return;
                };
                let p = &mut self.peers[i];
                if let Some(at) = p.l_outbox.iter().position(|(k, _)| *k == key) {
                    p.l_outbox.remove(at);
                    self.rep.commands.cancel_unsent += 1;
                } else if self.cancel_on_wire(i, key) {
                    self.rep.commands.cancel_sent += 1;
                } else {
                    self.rep.commands.cancel_unknown += 1;
                }
            }
            Command::Interest { peer, on } => {
                if on {
                    self.rep.commands.interest_on += 1;
                } else {
                    self.rep.commands.interest_off += 1;
                }
                if let Some(i) = self.connected_peer(peer) {
                    self.send_up(i, Up::Interest(on));
                }
            }
            Command::Hash {
                piece,
                generation,
                from,
                to,
                inline_finish,
            } => {
                if inline_finish {
                    self.rep.commands.inline_hashes += 1;
                } else {
                    self.rep.commands.hashes += 1;
                }
                match self.store.hash_submit(piece, generation, from, to) {
                    Ok(job) => {
                        let bytes = (to - from) as u64;
                        let done = if inline_finish {
                            self.pool.inline(self.now, bytes)
                        } else {
                            self.pool.submit(self.now, bytes)
                        };
                        self.jobs.push(Some(job));
                        self.push(done, SimEv::HashDone(self.jobs.len() - 1));
                    }
                    Err(e) => self.violation(e),
                }
            }
            Command::Publish { piece, generation } => {
                self.rep.commands.publishes += 1;
                match self.store.publish(piece, generation) {
                    Ok(()) => self.check_samples(),
                    Err(e) => self.violation(format!("I2: {e}")),
                }
            }
            Command::Reset {
                piece,
                new_generation,
                strike,
            } => {
                self.rep.commands.resets += 1;
                for s in &strike {
                    if let Some(r) = self.rep.peers.get_mut(s.0 as usize) {
                        r.strikes += 1;
                    }
                }
                if self.store.is_published(piece) && self.reader_pieces().contains(&piece) {
                    self.rep.readers.evicted_in_use += 1;
                }
                match self.store.reset(piece, new_generation) {
                    Ok(d) => {
                        if d.failed {
                            self.rep.bytes.failed_hash += d.bytes;
                        } else if !d.was_published {
                            self.rep.bytes.abandoned += d.bytes;
                        }
                    }
                    Err(e) => self.violation(format!("I6: {e}")),
                }
            }
            Command::MarkEvictable { piece, on } => {
                self.rep.commands.mark_evictable += 1;
                self.store.set_evictable(piece, on, self.now);
            }
            Command::Evict(piece) => {
                self.rep.commands.evicts += 1;
                if self.reader_pieces().contains(&piece) {
                    self.rep.readers.evicted_in_use += 1;
                }
                match self.store.evict(piece) {
                    Ok(read) => {
                        if !read {
                            self.rep.bytes.evicted_unread += self.geom.piece_size(piece) as u64;
                        }
                    }
                    Err(e) => self.violation(format!("I3: {e}")),
                }
            }
            Command::Escalate { level, .. } => {
                self.rep.commands.escalates += 1;
                *self.rep.escalations.entry(level).or_default() += 1;
            }
            Command::Fail { reader, err } => {
                self.rep.commands.fails += 1;
                self.fail_reader(reader, err);
            }
            Command::Disconnect { peer, why } => {
                self.rep.commands.disconnects += 1;
                if let Some(i) = self.connected_peer(peer) {
                    self.rep.peers[i].disconnected = Some(why);
                    self.drop_peer(i);
                    self.deliver(Event::PeerLeft(peer));
                    if self.scn.peer_cap.is_some() {
                        self.back_to_pool(i, why);
                    } else if let Some(d) = self.peers[i].spec.rejoin_after {
                        self.push(self.now + d, SimEv::Join(i));
                    }
                }
            }
            Command::Discover(_) => {
                self.rep.commands.discovers += 1;
                for i in 0..self.peers.len() {
                    if self.peers[i].spec.join_on_discover && !self.peers[i].discovered {
                        self.peers[i].discovered = true;
                        self.push(self.now + self.scn.net.discover_delay, SimEv::Join(i));
                    }
                }
            }
        }
    }

    /// Mark the oldest live on-wire request for `key` cancelled and send Cancel.
    fn cancel_on_wire(&mut self, i: usize, key: BlockKey) -> bool {
        let Some(q) = self.peers[i].l_wire.get_mut(&key) else {
            return false;
        };
        let Some(w) = q.iter_mut().find(|w| !w.cancelled) else {
            return false;
        };
        w.cancelled = true;
        self.send_up(i, Up::Cancel(key));
        true
    }
}
