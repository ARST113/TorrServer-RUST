//! Scenario description: the torrent, the simulated peers, the players and a timed
//! script of actions. A [`Scenario`] is plain data; [`crate::run`] turns it into a
//! [`crate::SimReport`].

use std::ops::Range;

use rand::{Rng, RngExt};
use seedpipe_sched::{AutoBuffer, BufferAsk, BurstConfig, SchedConfig};
use seedpipe_types::{Tick, ticks};

pub const KIB: u64 = 1024;
pub const MIB: u64 = 1024 * 1024;

/// One-way network delay added on top of `rtt / 2` for every message.
///
/// Messages on one connection never overtake each other (TCP keeps order), so a large
/// jitter sample delays the messages queued behind it too.
#[derive(Clone, Debug, PartialEq)]
pub enum Jitter {
    None,
    /// Uniform in `0..=max`.
    Uniform {
        max: Tick,
    },
    /// Exponential with this mean, truncated at `cap`.
    Exp {
        mean: Tick,
        cap: Tick,
    },
    /// Weighted buckets `(upper_bound, weight)` in ascending order; the sample is
    /// uniform inside the chosen bucket (from the previous bound). Meant for
    /// histograms recorded from real peers.
    Histogram(Vec<(Tick, u32)>),
}

impl Jitter {
    pub fn sample(&self, rng: &mut impl Rng) -> Tick {
        match self {
            Jitter::None => 0,
            Jitter::Uniform { max } => {
                if *max == 0 {
                    0
                } else {
                    rng.random_range(0..=*max)
                }
            }
            Jitter::Exp { mean, cap } => {
                // 1 - u is in (0, 1], so ln() is finite.
                let u: f64 = rng.random();
                let x = -(*mean as f64) * (1.0 - u).ln();
                (x.max(0.0) as Tick).min(*cap)
            }
            Jitter::Histogram(buckets) => {
                let total: u64 = buckets.iter().map(|b| b.1 as u64).sum();
                if total == 0 {
                    return 0;
                }
                let mut pick = rng.random_range(0..total);
                let mut lo = 0;
                for &(hi, w) in buckets {
                    if pick < w as u64 {
                        return if hi > lo {
                            rng.random_range(lo..=hi)
                        } else {
                            hi
                        };
                    }
                    pick -= w as u64;
                    lo = hi;
                }
                lo
            }
        }
    }
}

/// Which pieces a peer has when it connects.
#[derive(Clone, Debug, PartialEq)]
pub enum Holdings {
    /// A seeder. Fast peers announce it with HaveAll, others with a full bitfield.
    All,
    Nothing,
    /// Each piece independently with this probability (drawn from the scenario seed).
    Fraction(f64),
    /// Exactly these piece ranges.
    Pieces(Vec<Range<u32>>),
    /// Every piece except these ranges.
    AllExcept(Vec<Range<u32>>),
}

/// Random choke/unchoke cycling by the remote peer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Flap {
    /// Mean time unchoked before the peer chokes us again (exponential).
    pub mean_unchoked: Tick,
    /// Mean time choked before it unchokes us again (exponential).
    pub mean_choked: Tick,
}

/// How the remote peer decides to choke us.
#[derive(Clone, Debug, PartialEq)]
pub struct ChokePolicy {
    /// Unchoke `unchoke_delay` after our Interested arrives (normal seeder).
    /// If false, only a scripted [`Action::Unchoke`] unchokes us.
    pub unchoke_on_interest: bool,
    pub unchoke_delay: Tick,
    pub flap: Option<Flap>,
}

impl Default for ChokePolicy {
    fn default() -> Self {
        Self {
            unchoke_on_interest: true,
            unchoke_delay: 0,
            flap: None,
        }
    }
}

/// A simulated remote peer.
#[derive(Clone, Debug, PartialEq)]
pub struct PeerSpec {
    /// Upload rate towards us in bytes/s. 0 = dead: it accepts requests and never
    /// sends a block.
    pub rate: u64,
    /// Base round-trip time.
    pub rtt: Tick,
    pub jitter: Jitter,
    /// Request queue size the peer advertises (`reqq`).
    pub reqq: u16,
    /// Requests the peer actually queues; more are rejected (fast) or dropped.
    pub queue_limit: u16,
    /// BEP 6 support: Reject, HaveAll, reject-on-choke.
    pub fast: bool,
    pub holdings: Holdings,
    pub join_at: Tick,
    pub leave_at: Option<Tick>,
    /// After it leaves (or we disconnect it), connect again after this long.
    pub rejoin_after: Option<Tick>,
    /// Only connects after the scheduler emits `Discover` (a peer found by a fresh
    /// DHT lookup or re-announce).
    pub join_on_discover: bool,
    pub choke: ChokePolicy,
    /// Serves requests strictly FIFO and ignores Cancel: cancelled blocks still arrive.
    pub ignores_cancel: bool,
    /// Probability that a block it sends is corrupt (its piece then fails the hash).
    pub corrupt: f64,
    /// Known but not connected at start: with [`Scenario::peer_cap`] set, the peer
    /// waits in the standby pool (the engine's peer book) until a slot opens or a
    /// replacement dial goes out. Ignored without a cap.
    pub standby: bool,
    /// The book has a seed or fast hint for this peer (PEX seed flag, or a good
    /// last connection), so it is dialed before unhinted standby peers. A
    /// failed dial clears it, as the book drops an unconfirmed claim.
    pub seed_hint: bool,
    /// A standby peer whose dials time out (a stale address, or behind NAT).
    pub unreachable: bool,
}

impl PeerSpec {
    /// A have-all, fast, well-behaved seeder.
    pub fn seeder(rate: u64, rtt: Tick) -> Self {
        Self {
            rate,
            rtt,
            jitter: Jitter::None,
            reqq: 250,
            queue_limit: 250,
            fast: true,
            holdings: Holdings::All,
            join_at: 0,
            leave_at: None,
            rejoin_after: None,
            join_on_discover: false,
            choke: ChokePolicy::default(),
            ignores_cancel: false,
            corrupt: 0.0,
            standby: false,
            seed_hint: false,
            unreachable: false,
        }
    }

    /// Start in the standby pool instead of joining at `join_at` (needs
    /// [`Scenario::peer_cap`]).
    pub fn standby(mut self) -> Self {
        self.standby = true;
        self
    }
    /// The book knows this peer as a seeder, so it is dialed first.
    pub fn seed_hint(mut self) -> Self {
        self.seed_hint = true;
        self
    }
    /// Every dial to this standby peer times out.
    pub fn unreachable(mut self) -> Self {
        self.unreachable = true;
        self
    }

    pub fn jitter(mut self, j: Jitter) -> Self {
        self.jitter = j;
        self
    }
    pub fn fast(mut self, on: bool) -> Self {
        self.fast = on;
        self
    }
    pub fn holdings(mut self, h: Holdings) -> Self {
        self.holdings = h;
        self
    }
    pub fn join_at(mut self, t: Tick) -> Self {
        self.join_at = t;
        self
    }
    pub fn leave_at(mut self, t: Tick) -> Self {
        self.leave_at = Some(t);
        self
    }
    pub fn rejoin_after(mut self, t: Tick) -> Self {
        self.rejoin_after = Some(t);
        self
    }
    pub fn join_on_discover(mut self) -> Self {
        self.join_on_discover = true;
        self
    }
    /// FIFO, ignores Cancel, no BEP 6 (so no Reject either).
    pub fn ignores_cancel(mut self) -> Self {
        self.ignores_cancel = true;
        self.fast = false;
        self
    }
    pub fn corrupt(mut self, p: f64) -> Self {
        self.corrupt = p;
        self
    }
    pub fn reqq(mut self, n: u16) -> Self {
        self.reqq = n;
        self.queue_limit = n;
        self
    }
    pub fn choke_policy(mut self, c: ChokePolicy) -> Self {
        self.choke = c;
        self
    }
    pub fn flap(mut self, f: Flap) -> Self {
        self.choke.flap = Some(f);
        self
    }
    /// Unchokes us and accepts requests, but never sends data.
    pub fn dead(mut self) -> Self {
        self.rate = 0;
        self
    }
}

/// How a player seeks. Players open a new HTTP connection per seek; whether the old
/// one is closed before or after the new one opens differs between players.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeekStyle {
    CloseThenOpen,
    OpenThenClose,
}

/// A media player reading one stream.
#[derive(Clone, Debug, PartialEq)]
pub struct PlaySpec {
    /// Playback rate in bytes/s. `None` reads flat out (a download, not a player).
    pub bitrate: Option<u64>,
    /// Bytes the player buffers ahead of playback before it stops reading (socket
    /// backpressure).
    pub buffer: u64,
    /// Bytes buffered after an open before playback starts.
    pub startup: u64,
    pub seek_style: SeekStyle,
    /// Pass the bitrate to the scheduler as a prober hint in `ReaderOpen`.
    pub announce_bitrate: bool,
    /// After a `Fail`, re-open at the same position after this long.
    pub retry_after_fail: Option<Tick>,
    /// Bytes each stream opened by the script reads before it closes (a
    /// client that asked for a closed range, or that stops reading). `None`:
    /// to the end of the file.
    pub range: Option<u64>,
    /// Tell the scheduler where a stream that stops before the end of the
    /// file ends (`Event::ReaderOpen::end`), as the engine does for a closed
    /// HTTP range. Without it the stream looks like an open range that the
    /// client abandons.
    pub announce_end: bool,
    /// Back-to-back streams, as the seek bench issues them: each time a
    /// stream has read to its end, open the next `(file offset, bytes)` after
    /// `chain_gap`. Each is a seek sample.
    pub chain: Vec<(u64, u64)>,
    pub chain_gap: Tick,
    /// Buffer before play: each scripted `Open` first warms a prebuffer
    /// (as the TV app, the web console and Lampa do) and starts the stream
    /// once it is ready, by the engine's rule. The media rate is known once
    /// the file's first 2 MiB are in (the container probe). `None`: open at
    /// once.
    pub prebuffer: Option<BufferAsk>,
    /// The Auto rule's tuning, for [`BufferAsk::Auto`].
    pub auto_buffer: AutoBuffer,
}

impl PlaySpec {
    /// A player at `bitrate` bytes/s buffering 10 s (at least 2 MiB) ahead.
    pub fn player(bitrate: u64) -> Self {
        Self {
            bitrate: Some(bitrate),
            buffer: (bitrate * 10).max(2 * MIB),
            startup: MIB,
            seek_style: SeekStyle::CloseThenOpen,
            announce_bitrate: false,
            retry_after_fail: None,
            range: None,
            announce_end: false,
            chain: Vec::new(),
            chain_gap: 0,
            prebuffer: None,
            auto_buffer: AutoBuffer::default(),
        }
    }
    /// Reads as fast as data arrives.
    pub fn download() -> Self {
        Self {
            bitrate: None,
            ..Self::player(1_000_000)
        }
    }
    pub fn buffer(mut self, b: u64) -> Self {
        self.buffer = b;
        self
    }
    pub fn seek_style(mut self, s: SeekStyle) -> Self {
        self.seek_style = s;
        self
    }
    pub fn announce_bitrate(mut self) -> Self {
        self.announce_bitrate = true;
        self
    }
    pub fn retry_after_fail(mut self, t: Tick) -> Self {
        self.retry_after_fail = Some(t);
        self
    }
    /// Streams read `len` bytes, then close (see [`PlaySpec::range`]);
    /// `announce` passes their end to the scheduler.
    pub fn range(mut self, len: u64, announce: bool) -> Self {
        self.range = Some(len);
        self.announce_end = announce;
        self
    }
    /// Buffer before play (see [`PlaySpec::prebuffer`]).
    pub fn prebuffer(mut self, ask: BufferAsk) -> Self {
        self.prebuffer = Some(ask);
        self
    }
    /// Back-to-back ranged streams (see [`PlaySpec::chain`]).
    pub fn chain(mut self, streams: Vec<(u64, u64)>, gap: Tick) -> Self {
        self.chain = streams;
        self.chain_gap = gap;
        self
    }
}

/// A scripted step. `player` and `peer` are indexes into [`Scenario::players`] and
/// [`Scenario::peers`]; offsets are relative to the start of the file.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Open a stream on `file` at `off` (closes the player's current stream first).
    Open {
        player: u32,
        file: u32,
        off: u64,
    },
    /// Seek: a new stream at `off` in the same file, per the player's [`SeekStyle`].
    Seek {
        player: u32,
        off: u64,
    },
    /// Stop playback; the player keeps reading until its buffer is full.
    Pause {
        player: u32,
    },
    Resume {
        player: u32,
    },
    Close {
        player: u32,
    },
    PeerJoin(u32),
    PeerLeave(u32),
    /// The remote peer chokes us and keeps us choked until [`Action::Unchoke`].
    Choke(u32),
    Unchoke(u32),
    SetRate {
        peer: u32,
        rate: u64,
    },
    /// The remote peer completes a piece and announces it.
    Have {
        peer: u32,
        piece: u32,
    },
    /// Another torrent needs memory: the store evicts up to this many slabs of pieces
    /// marked evictable (oldest first) and reports `Evicted` for each.
    Pressure {
        slabs: u32,
    },
    /// The platform changes the cache burst's limit (total cap in bytes), as the
    /// engine's allowance does; a lower one shrinks the cap at once. Needs
    /// [`Scenario::burst`].
    BurstLimit {
        bytes: u64,
    },
}

/// A cache burst (DESIGN §6.4) as the engine runs it: every `every` the
/// simulator asks the scheduler for its [`seedpipe_sched::BurstDemand`], runs the
/// [`seedpipe_sched::Burst`] policy and grows the budget's cap (with
/// `CapChanged`), or frees evictable pieces oldest first (`Evicted`, as the
/// engine's pool steals them) and lowers the cap no further than the slabs held.
#[derive(Clone, Debug, PartialEq)]
pub struct BurstSpec {
    /// The most the cap may reach, in bytes (the engine's configured burst
    /// within the platform's allowance).
    pub limit: u64,
    pub cfg: BurstConfig,
    /// The engine's controller period.
    pub every: Tick,
}

impl BurstSpec {
    pub fn new(limit: u64) -> Self {
        Self {
            limit,
            cfg: BurstConfig::default(),
            every: ticks::ms(500),
        }
    }
}

/// Engine-side timing knobs.
#[derive(Clone, Debug, PartialEq)]
pub struct NetConfig {
    /// Time a Request sits in the peer's outbox before it is written to the socket.
    /// A `Retract` inside this window is free; after it, it becomes a Cancel.
    pub outbox_delay: Tick,
    /// Time from a `Discover` command until a `join_on_discover` peer connects.
    pub discover_delay: Tick,
    /// Readers are stepped at this interval.
    pub reader_quantum: Tick,
    /// `ReaderMoved` is sent at most this often (plus on discontinuities).
    pub moved_min_interval: Tick,
    /// A reader that has not pulled bytes for this long is reported `ReaderPaused`.
    pub pause_after: Tick,
    /// Our own download link in bytes/s, shared by every connection: blocks
    /// queue for it in arrival order. `None`: unlimited.
    pub downlink: Option<u64>,
    /// Data the downlink's bottleneck buffer holds before the senders back
    /// off (TCP fills a drop-tail buffer). 100 ms is a well-behaved link; a
    /// 2.4 GHz Wi-Fi access point with a deep buffer holds several hundred
    /// ms (`scenarios::wifi_downlink`). Only with `downlink`.
    pub link_queue: Tick,
    /// Time of its upload rate each remote peer has committed to its socket
    /// send buffer: the first `ceil(rate * send_buffer / block)` queued
    /// requests are past the reach of a Cancel and are sent whatever we say
    /// (libtorrent reads requests into its send buffer ahead of the socket,
    /// and the kernel buffer adds more). 0: only the block being sent.
    pub send_buffer: Tick,
}

impl Default for NetConfig {
    fn default() -> Self {
        Self {
            outbox_delay: ticks::us(200),
            discover_delay: ticks::ms(500),
            reader_quantum: ticks::ms(10),
            moved_min_interval: ticks::ms(50),
            pause_after: ticks::secs(30),
            downlink: None,
            link_queue: ticks::ms(100),
            send_buffer: 0,
        }
    }
}

/// Hash pool model.
#[derive(Clone, Debug, PartialEq)]
pub struct HashConfig {
    /// Bytes/s per pool thread.
    pub pool_rate: u64,
    pub pool_threads: u32,
    /// Bytes/s for tails the actor hashes inline.
    pub inline_rate: u64,
}

impl Default for HashConfig {
    fn default() -> Self {
        Self {
            pool_rate: 500_000_000,
            pool_threads: 2,
            inline_rate: 300_000_000,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Limits {
    /// Abort the run after this many simulator events.
    pub max_events: u64,
    /// Stop at the first violation (the state after a broken invariant is not
    /// meaningful). With `false`, the run continues and violations are collected.
    pub strict: bool,
    /// Call `check_invariants` after every N-th scheduler event (1 = every event,
    /// 0 = never).
    pub check_every: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_events: 50_000_000,
            strict: true,
            check_every: 1,
        }
    }
}

/// A complete simulation input.
#[derive(Clone, Debug)]
pub struct Scenario {
    pub name: String,
    pub seed: u64,
    pub piece_len: u32,
    /// File lengths in torrent order.
    pub files: Vec<u64>,
    /// Memory cap for the payload (the slab budget), in bytes.
    pub cap_bytes: u64,
    pub sched: SchedConfig,
    pub peers: Vec<PeerSpec>,
    pub players: Vec<PlaySpec>,
    /// Timed actions; order between equal times is the order in this list.
    pub script: Vec<(Tick, Action)>,
    pub duration: Tick,
    /// Seek latency is the time until this many bytes after the new position are
    /// readable (DESIGN §12: the first MiB).
    pub seek_unit: u64,
    pub net: NetConfig,
    pub hash: HashConfig,
    pub limits: Limits,
    /// The engine's peer target. `None` (the default): every peer joins at its
    /// `join_at` and nothing models the connector. With a cap, standby peers wait
    /// in a pool and a once-a-second connection tick fills free slots, dials past
    /// the cap while the scheduler reports replaceable peers, and trims overflow
    /// through [`crate::Driver::turnover`].
    pub peer_cap: Option<usize>,
    /// Replacement dials allowed past `peer_cap` at once (the engine's
    /// `replace_dials`); connected peers never exceed `peer_cap + replace_dials`.
    pub replace_dials: usize,
    /// Grow the cap above `cap_bytes` while a reader is download-bound. `None`
    /// (the default): the cap stays at `cap_bytes`.
    pub burst: Option<BurstSpec>,
}

impl Scenario {
    pub fn new(name: &str, seed: u64, piece_len: u32, files: &[u64]) -> Self {
        Self {
            name: name.to_string(),
            seed,
            piece_len,
            files: files.to_vec(),
            cap_bytes: 64 * MIB,
            sched: SchedConfig::default(),
            peers: Vec::new(),
            players: Vec::new(),
            script: Vec::new(),
            duration: ticks::secs(60),
            seek_unit: MIB,
            net: NetConfig::default(),
            hash: HashConfig::default(),
            limits: Limits::default(),
            peer_cap: None,
            replace_dials: 4,
            burst: None,
        }
    }

    /// Burst the cap up to `limit` bytes (see [`Scenario::burst`]).
    pub fn burst(mut self, limit: u64) -> Self {
        self.burst = Some(BurstSpec::new(limit));
        self
    }

    /// Cap the connected peers at `n` (see [`Scenario::peer_cap`]).
    pub fn peer_cap(mut self, n: usize) -> Self {
        self.peer_cap = Some(n);
        self
    }

    pub fn cap(mut self, bytes: u64) -> Self {
        self.cap_bytes = bytes;
        self
    }
    pub fn duration(mut self, t: Tick) -> Self {
        self.duration = t;
        self
    }
    pub fn peer(mut self, p: PeerSpec) -> Self {
        self.peers.push(p);
        self
    }
    pub fn peers(mut self, n: usize, p: PeerSpec) -> Self {
        for _ in 0..n {
            self.peers.push(p.clone());
        }
        self
    }
    pub fn player(mut self, p: PlaySpec) -> Self {
        self.players.push(p);
        self
    }
    pub fn at(mut self, t: Tick, a: Action) -> Self {
        self.script.push((t, a));
        self
    }
    pub fn sched_config(mut self, c: SchedConfig) -> Self {
        self.sched = c;
        self
    }

    /// Stall timeout of the configured scheduler (last rung of the ladder).
    pub fn stall_timeout(&self) -> Tick {
        self.sched.stall_ladder[3]
    }
}
