//! Simulation results and metric definitions.
//!
//! All byte counters are block payload bytes as they would cross the wire.
//!
//! - `downloaded`: every block that arrived for a request we had made, in any state.
//! - `committed`: arrivals whose claim succeeded (the block was empty in the current
//!   generation). These are the useful bytes.
//! - `dup`: arrivals whose claim failed because the block was already filled or the
//!   piece already published (a duplicate copy).
//! - `stale`: arrivals for a generation that was reset or evicted meanwhile.
//! - `cancelled_arrived`: arrivals for a request we had cancelled (or retracted after
//!   it was written). They may still be committed; this counts peers' cancel latency
//!   and peers that ignore Cancel.
//! - `abandoned`: committed bytes later thrown away by `Reset` of a piece that was
//!   never published and had not failed its hash (memory reclaimed from a partial).
//! - `failed_hash`: committed bytes thrown away because the piece failed its hash.
//! - `waste` = dup + stale + abandoned (bytes downloaded for nothing, excluding the
//!   unavoidable cost of corrupt peers).
//!
//! Throughput (fast-seeder scenarios, sampled once a second without adding events):
//!
//! - fast set: peers offering at least 4 times the median peer rate (empty in a
//!   uniform swarm, where the shortfall is then 0).
//! - `throughput_shortfall_pct` = 100 × (1 − read / (fast set's combined rate × time
//!   since the first open)), floored at 0: how far the players fell short of what the
//!   fast peers alone could have delivered.
//! - `head_wait_p90_ms`: 90th percentile of reader wait episodes (from a
//!   `ReaderWaiting` until the piece was readable, or the reader went away).
//! - `peak_verified_ahead_mib`: the most published bytes past the piece the slowest
//!   open reader is in, over the once-a-second samples.
//!
//! Seek latency: from the `ReaderOpen` at a new position until every piece covering
//! the next `seek_unit` bytes (1 MiB, clipped at the end of the file) is published at
//! the same time. The first open of each player is a "startup" sample and is kept
//! apart from seeks. A sample whose reader closed or seeked again before it completed
//! is "incomplete" and is not part of the percentiles.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use seedpipe_sched::{DropReason, SchedStats, StreamError};
use seedpipe_types::{PeerSlot, ReaderId, Tick, ticks};

use crate::budget::BudgetStats;

#[derive(Clone, Debug, PartialEq)]
pub struct SeekSample {
    pub player: u32,
    pub reader: ReaderId,
    /// Absolute torrent offset.
    pub pos: u64,
    pub opened_at: Tick,
    /// First open of this player (startup), not a seek.
    pub initial: bool,
    /// Pieces needed for the seek interval that had no data or requests at open.
    pub cold_pieces: usize,
    /// Time from open until the piece holding `pos` was readable.
    pub first_byte: Option<Tick>,
    /// Time from open until the first `seek_unit` bytes were readable.
    pub latency: Option<Tick>,
    /// The reader went away before the sample completed.
    pub abandoned: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LatencyStats {
    pub count: usize,
    pub p50: Tick,
    pub p90: Tick,
    pub p99: Tick,
    pub max: Tick,
    pub mean: Tick,
}

impl LatencyStats {
    /// Nearest-rank percentiles.
    pub fn from_samples(mut v: Vec<Tick>) -> Self {
        if v.is_empty() {
            return Self::default();
        }
        v.sort_unstable();
        let n = v.len();
        let pick = |p: f64| {
            let rank = ((p * n as f64).ceil() as usize).clamp(1, n);
            v[rank - 1]
        };
        let sum: u128 = v.iter().map(|&x| x as u128).sum();
        Self {
            count: n,
            p50: pick(0.5),
            p90: pick(0.9),
            p99: pick(0.99),
            max: v[n - 1],
            mean: (sum / n as u128) as Tick,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ByteStats {
    pub downloaded: u64,
    pub committed: u64,
    pub dup: u64,
    pub stale: u64,
    pub cancelled_arrived: u64,
    pub abandoned: u64,
    pub failed_hash: u64,
    /// Blocks no request of ours matched (dropped by the engine).
    pub unsolicited: u64,
    /// Published pieces evicted before any reader read them.
    pub evicted_unread: u64,
    /// Bytes handed to players.
    pub read_by_players: u64,
    /// Bytes handed to players from a piece containing corrupt data. Must be 0.
    pub wrong_served: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryStats {
    pub cap_slabs: u32,
    pub emergency_slabs: u32,
    /// Peak slabs reserved in the budget.
    pub peak_held_slabs: u32,
    /// Peak slabs the store actually allocated.
    pub peak_store_slabs: u32,
    /// Peak number of pieces in the Partial state at once.
    pub peak_partials: u32,
    pub final_held_slabs: u32,
    /// Highest and last cap in slabs: `cap_slabs` unless a cache burst moved it.
    pub peak_cap_slabs: u32,
    pub final_cap_slabs: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReaderStats {
    pub opened: u64,
    pub closed: u64,
    /// Playback underruns after playback had started (buffer ran dry).
    pub stalls: u64,
    pub stall_time: Tick,
    /// Longest continuous time a reader waited for a piece.
    pub max_wait: Tick,
    pub waiting_events: u64,
    pub moved_events: u64,
    pub paused_events: u64,
    /// Evictions of a piece that an open reader was positioned in.
    pub evicted_in_use: u64,
    /// Every wait episode: (start, duration).
    pub waits: Vec<(Tick, Tick)>,
    /// For each scripted open: time from the open (pressing Play, the
    /// prebuffer's start with [`crate::PlaySpec::prebuffer`]) to playback
    /// starting.
    pub play_starts: Vec<Tick>,
    /// Stalls and stall time from the first playback start's minute: the
    /// pauses a buffer before play is meant to prevent.
    pub early_stalls: u64,
    pub early_stall_time: Tick,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandStats {
    pub requests: u64,
    pub critical_requests: u64,
    /// Requests sent to a peer that was choking us (as far as the engine knew).
    pub requests_while_choked: u64,
    pub retract_free: u64,
    /// Retract of a request already written: turned into a Cancel.
    pub retract_late: u64,
    pub retract_unknown: u64,
    /// Cancel of a request still in the outbox: removed, nothing sent.
    pub cancel_unsent: u64,
    pub cancel_sent: u64,
    pub cancel_unknown: u64,
    pub interest_on: u64,
    pub interest_off: u64,
    pub hashes: u64,
    pub inline_hashes: u64,
    pub publishes: u64,
    pub resets: u64,
    pub evicts: u64,
    pub mark_evictable: u64,
    pub escalates: u64,
    pub fails: u64,
    pub disconnects: u64,
    pub discovers: u64,
    /// Pieces the store evicted on its own under [`crate::Action::Pressure`].
    pub pressure_evictions: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerReport {
    pub slot: PeerSlot,
    pub joins: u32,
    pub requests_received: u64,
    pub blocks_sent: u64,
    pub bytes_sent: u64,
    pub cancels_received: u64,
    pub cancels_honored: u64,
    pub rejects_sent: u64,
    /// Requests the peer dropped or rejected: choked, missing piece, queue full.
    pub refused: u64,
    pub queue_overflow: u64,
    /// Times this peer was named in a `Reset` strike list.
    pub strikes: u32,
    pub disconnected: Option<DropReason>,
    /// The upload rate the scenario gave it (bytes/s).
    pub rate: u64,
    /// It held every piece at the start (`Holdings::All`).
    pub seed: bool,
    /// When it last connected.
    pub last_join: Option<Tick>,
    /// Total time connected.
    pub connected_time: Tick,
}

impl PeerReport {
    /// Bytes sent per second connected, as a fraction of its rate.
    pub fn utilisation(&self) -> f64 {
        let offered = self.rate as f64 * ticks::as_secs_f64(self.connected_time);
        if offered > 0.0 {
            self.bytes_sent as f64 / offered
        } else {
            0.0
        }
    }
}

/// Counters of the fast-seeder machinery (turnover and head rescue), from
/// [`crate::Driver::turnover_stats`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TurnoverStats {
    pub slow_drops: u64,
    pub rescue_retracts: u64,
    pub rescue_dups: u64,
}

/// State sampled once a second (at whole seconds of virtual time).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sample {
    pub at: Tick,
    /// Cumulative bytes handed to players.
    pub read: u64,
    /// Peers connected.
    pub connected: u32,
    /// Published bytes past the piece the slowest open reader is in.
    pub verified_ahead: u64,
    /// Partial pieces in the store.
    pub partials: u32,
    /// The cap in slabs (it moves only with a cache burst) and the slabs held.
    pub cap_slabs: u32,
    pub held_slabs: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailRecord {
    pub at: Tick,
    pub reader: ReaderId,
    pub err: StreamError,
    pub opened_at: Option<Tick>,
    /// When the reader started its current wait.
    pub waiting_since: Option<Tick>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SimReport {
    pub scenario: String,
    pub seed: u64,
    pub sim_end: Tick,
    pub events: u64,
    pub sched_events: u64,
    pub ticks: u64,
    pub aborted: Option<String>,
    /// First violations (capped); `violation_count` has the total.
    pub violations: Vec<String>,
    pub violation_count: u64,
    pub seeks: Vec<SeekSample>,
    pub bytes: ByteStats,
    pub memory: MemoryStats,
    pub readers: ReaderStats,
    pub commands: CommandStats,
    pub peers: Vec<PeerReport>,
    pub fails: Vec<FailRecord>,
    /// Escalate commands by level.
    pub escalations: BTreeMap<u8, u64>,
    pub sched: SchedStats,
    pub budget: BudgetStats,
    pub hash_max_queue_wait: Tick,
    pub turnover: TurnoverStats,
    pub timeline: Vec<Sample>,
    /// Peers dialed from the standby pool (only with a peer cap).
    pub dials: u32,
    /// When each peer was dropped as slow (`DropReason::Slow`).
    pub slow_drop_times: Vec<Tick>,
}

fn pct(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        0.0
    } else {
        part as f64 * 100.0 / whole as f64
    }
}

fn ms(t: Tick) -> f64 {
    t as f64 / 1000.0
}

impl SimReport {
    /// Latency of completed seeks (not startups).
    pub fn seek_stats(&self) -> LatencyStats {
        LatencyStats::from_samples(
            self.seeks
                .iter()
                .filter(|s| !s.initial)
                .filter_map(|s| s.latency)
                .collect(),
        )
    }
    /// Latency of completed first opens.
    pub fn startup_stats(&self) -> LatencyStats {
        LatencyStats::from_samples(
            self.seeks
                .iter()
                .filter(|s| s.initial)
                .filter_map(|s| s.latency)
                .collect(),
        )
    }
    pub fn first_byte_stats(&self) -> LatencyStats {
        LatencyStats::from_samples(
            self.seeks
                .iter()
                .filter(|s| !s.initial)
                .filter_map(|s| s.first_byte)
                .collect(),
        )
    }
    /// Seeks that never completed. Abandoned ones (the player moved on) are
    /// excluded unless `include_abandoned`.
    pub fn incomplete_seeks(&self, include_abandoned: bool) -> usize {
        self.seeks
            .iter()
            .filter(|s| s.latency.is_none() && (include_abandoned || !s.abandoned))
            .count()
    }
    pub fn seek_count(&self) -> usize {
        self.seeks.iter().filter(|s| !s.initial).count()
    }

    /// Duplicate bytes as a percentage of all bytes downloaded.
    pub fn dup_pct(&self) -> f64 {
        pct(self.bytes.dup, self.bytes.downloaded)
    }
    pub fn waste_bytes(&self) -> u64 {
        self.bytes.dup + self.bytes.stale + self.bytes.abandoned
    }
    /// (dup + stale + abandoned) as a percentage of all bytes downloaded.
    pub fn waste_pct(&self) -> f64 {
        pct(self.waste_bytes(), self.bytes.downloaded)
    }
    pub fn cancelled_arrived_pct(&self) -> f64 {
        pct(self.bytes.cancelled_arrived, self.bytes.downloaded)
    }
    pub fn peak_held_bytes(&self) -> u64 {
        self.memory.peak_held_slabs as u64 * seedpipe_types::SLAB_LEN as u64
    }
    pub fn cap_bytes(&self) -> u64 {
        self.memory.cap_slabs as u64 * seedpipe_types::SLAB_LEN as u64
    }

    /// Problems that are bugs regardless of tuning: invariant or contract violations,
    /// wrong bytes, memory over the cap plus headroom, evicting pieces in use.
    pub fn correctness_failures(&self) -> Vec<String> {
        let mut f = Vec::new();
        if let Some(a) = &self.aborted {
            f.push(format!("aborted: {a}"));
        }
        if self.violation_count > 0 {
            f.push(format!(
                "{} violation(s); first: {}",
                self.violation_count,
                self.violations.join(" | ")
            ));
        }
        if self.bytes.wrong_served > 0 {
            f.push(format!(
                "{} wrong bytes served to players",
                self.bytes.wrong_served
            ));
        }
        let cap = self.memory.cap_slabs.max(self.memory.peak_cap_slabs);
        if self.memory.peak_held_slabs > cap + self.memory.emergency_slabs {
            f.push(format!(
                "peak reservation {} slabs > cap {cap} + headroom",
                self.memory.peak_held_slabs
            ));
        }
        if self.budget.cap_below_held > 0 {
            f.push(format!(
                "{} cap change(s) below the slabs held",
                self.budget.cap_below_held
            ));
        }
        if self.budget.release_underflow > 0 {
            f.push(format!(
                "{} budget release underflow(s)",
                self.budget.release_underflow
            ));
        }
        if self.readers.evicted_in_use > 0 {
            f.push(format!(
                "{} eviction(s) of a piece an open reader was in",
                self.readers.evicted_in_use
            ));
        }
        f
    }

    /// Panic with the report if any correctness failure is present.
    pub fn assert_clean(&self) {
        let f = self.correctness_failures();
        if !f.is_empty() {
            panic!(
                "simulation {} seed {} is not clean:\n  - {}\n{}",
                self.scenario,
                self.seed,
                f.join("\n  - "),
                self.summary()
            );
        }
    }

    /// Wait episodes that started at or after `from`.
    pub fn head_wait_stats(&self, from: Tick) -> LatencyStats {
        LatencyStats::from_samples(
            self.readers
                .waits
                .iter()
                .filter(|w| w.0 >= from)
                .map(|w| w.1)
                .collect(),
        )
    }

    /// Peers offering at least 4 times the median peer rate (none in a uniform
    /// swarm).
    pub fn fast_set(&self) -> impl Iterator<Item = &PeerReport> {
        let mut rates: Vec<u64> = self.peers.iter().map(|p| p.rate).collect();
        rates.sort_unstable();
        let median = rates.get(rates.len() / 2).copied().unwrap_or(0);
        self.peers
            .iter()
            .filter(move |p| p.rate > 0 && p.rate >= median.saturating_mul(4))
    }

    /// Combined rate of the fast set in bytes/s.
    pub fn fast_offered(&self) -> u64 {
        self.fast_set().map(|p| p.rate).sum()
    }

    /// Bytes/s read by players between the samples at `from` and `to` (whole
    /// seconds, clipped to the run).
    pub fn read_rate(&self, from: Tick, to: Tick) -> f64 {
        let at = |t: Tick| {
            self.timeline
                .iter()
                .rev()
                .find(|s| s.at <= t)
                .copied()
                .unwrap_or_default()
        };
        let (a, b) = (at(from), at(to));
        if b.at <= a.at {
            return 0.0;
        }
        (b.read - a.read) as f64 / ticks::as_secs_f64(b.at - a.at)
    }

    /// See the module docs.
    pub fn throughput_shortfall_pct(&self) -> f64 {
        let Some(start) = self.seeks.first().map(|s| s.opened_at) else {
            return 0.0;
        };
        let offered =
            self.fast_offered() as f64 * ticks::as_secs_f64(self.sim_end.saturating_sub(start));
        if offered <= 0.0 {
            return 0.0;
        }
        (100.0 * (1.0 - self.bytes.read_by_players as f64 / offered)).max(0.0)
    }

    pub fn peak_verified_ahead_mib(&self) -> f64 {
        let peak = self.timeline.iter().map(|s| s.verified_ahead).max();
        peak.unwrap_or(0) as f64 / (1024.0 * 1024.0)
    }

    /// Most partial pieces at any whole second from `from` on (the start-up
    /// burst, before any rate sample, excluded).
    pub fn peak_partials_from(&self, from: Tick) -> u32 {
        self.timeline
            .iter()
            .filter(|s| s.at >= from)
            .map(|s| s.partials)
            .max()
            .unwrap_or(0)
    }

    pub fn peak_connected(&self) -> u32 {
        self.timeline.iter().map(|s| s.connected).max().unwrap_or(0)
    }

    /// Lower-is-better throughput metrics for the fast-seeder golden files (kept
    /// apart from [`Self::golden_metrics`] so older golden files stay complete).
    pub fn throughput_metrics(&self) -> Vec<(String, f64)> {
        vec![
            (
                "throughput_shortfall_pct".into(),
                self.throughput_shortfall_pct(),
            ),
            ("head_wait_p90_ms".into(), ms(self.head_wait_stats(0).p90)),
            (
                "peak_verified_ahead_mib".into(),
                self.peak_verified_ahead_mib(),
            ),
        ]
    }

    /// Lower-is-better metrics for golden regression files.
    pub fn golden_metrics(&self) -> Vec<(String, f64)> {
        let s = self.seek_stats();
        let st = self.startup_stats();
        vec![
            ("seek_p50_ms".into(), ms(s.p50)),
            ("seek_p90_ms".into(), ms(s.p90)),
            ("seek_max_ms".into(), ms(s.max)),
            ("startup_p50_ms".into(), ms(st.p50)),
            ("dup_pct".into(), self.dup_pct()),
            ("waste_pct".into(), self.waste_pct()),
            ("cancelled_arrived_pct".into(), self.cancelled_arrived_pct()),
            (
                "peak_held_mib".into(),
                self.peak_held_bytes() as f64 / (1024.0 * 1024.0),
            ),
        ]
    }

    pub fn summary(&self) -> String {
        let mut o = String::new();
        let s = self.seek_stats();
        let st = self.startup_stats();
        let fb = self.first_byte_stats();
        let _ = writeln!(
            o,
            "== {} (seed {}) t={:.1}s events={} sched_events={} ticks={}",
            self.scenario,
            self.seed,
            ticks::as_secs_f64(self.sim_end),
            self.events,
            self.sched_events,
            self.ticks
        );
        if let Some(a) = &self.aborted {
            let _ = writeln!(o, "   ABORTED: {a}");
        }
        let _ = writeln!(
            o,
            "   seeks n={} p50={:.0}ms p90={:.0}ms p99={:.0}ms max={:.0}ms mean={:.0}ms incomplete={} (abandoned {}) | first-byte p50={:.0}ms | startup n={} p50={:.0}ms",
            s.count,
            ms(s.p50),
            ms(s.p90),
            ms(s.p99),
            ms(s.max),
            ms(s.mean),
            self.incomplete_seeks(false),
            self.incomplete_seeks(true) - self.incomplete_seeks(false),
            ms(fb.p50),
            st.count,
            ms(st.p50)
        );
        let b = &self.bytes;
        let _ = writeln!(
            o,
            "   bytes down={} committed={} dup={} ({:.2}%) stale={} cancelled-arrived={} ({:.2}%) abandoned={} failed-hash={} waste={:.2}% unsolicited={} read={} wrong={}",
            b.downloaded,
            b.committed,
            b.dup,
            self.dup_pct(),
            b.stale,
            b.cancelled_arrived,
            self.cancelled_arrived_pct(),
            b.abandoned,
            b.failed_hash,
            self.waste_pct(),
            b.unsolicited,
            b.read_by_players,
            b.wrong_served
        );
        let m = &self.memory;
        let _ = writeln!(
            o,
            "   memory cap={} slabs (+{} headroom) peak-held={} peak-store={} peak-partials={} final-held={}",
            m.cap_slabs,
            m.emergency_slabs,
            m.peak_held_slabs,
            m.peak_store_slabs,
            m.peak_partials,
            m.final_held_slabs
        );
        if m.peak_cap_slabs != m.cap_slabs || m.final_cap_slabs != m.cap_slabs {
            let _ = writeln!(
                o,
                "   burst peak-cap={} final-cap={} cap-changes={}",
                m.peak_cap_slabs, m.final_cap_slabs, self.budget.cap_changes
            );
        }
        let r = &self.readers;
        let _ = writeln!(
            o,
            "   readers opened={} closed={} stalls={} stall-time={:.0}ms max-wait={:.0}ms waiting-ev={} moved-ev={} paused-ev={} fails={}",
            r.opened,
            r.closed,
            r.stalls,
            ms(r.stall_time),
            ms(r.max_wait),
            r.waiting_events,
            r.moved_events,
            r.paused_events,
            self.fails.len()
        );
        let c = &self.commands;
        let _ = writeln!(
            o,
            "   cmds req={} (crit {}, while-choked {}) retract={}/{} late cancel={}+{} unsent hash={}+{} inline publish={} reset={} evict={} escalate={} disconnect={} discover={}",
            c.requests,
            c.critical_requests,
            c.requests_while_choked,
            c.retract_free,
            c.retract_late,
            c.cancel_sent,
            c.cancel_unsent,
            c.hashes,
            c.inline_hashes,
            c.publishes,
            c.resets,
            c.evicts,
            c.escalates,
            c.disconnects,
            c.discovers
        );
        if !self.timeline.is_empty() {
            let t = &self.turnover;
            let _ = writeln!(
                o,
                "   throughput fast-offered={:.1}MB/s shortfall={:.1}% head-wait p90={:.0}ms peak-verified-ahead={:.1}MiB peak-connected={} dials={} slow-drops={} rescue retract={} dup={}",
                self.fast_offered() as f64 / 1e6,
                self.throughput_shortfall_pct(),
                ms(self.head_wait_stats(0).p90),
                self.peak_verified_ahead_mib(),
                self.peak_connected(),
                self.dials,
                t.slow_drops,
                t.rescue_retracts,
                t.rescue_dups
            );
        }
        for v in self.violations.iter().take(5) {
            let _ = writeln!(o, "   VIOLATION {v}");
        }
        o
    }

    /// The whole report as JSON (for benches and CI artifacts).
    pub fn to_json(&self) -> String {
        let s = self.seek_stats();
        let st = self.startup_stats();
        let mut j = Json::obj();
        j.str("scenario", &self.scenario);
        j.num("seed", self.seed);
        j.num("sim_end_us", self.sim_end);
        j.num("events", self.events);
        j.num("sched_events", self.sched_events);
        j.opt_str("aborted", self.aborted.as_deref());
        j.num("violation_count", self.violation_count);
        j.raw("violations", &json_str_array(&self.violations));
        j.raw("seek", &latency_json(&s));
        j.raw("startup", &latency_json(&st));
        j.num("seeks_incomplete", self.incomplete_seeks(false));
        let b = &self.bytes;
        let mut bj = Json::obj();
        bj.num("downloaded", b.downloaded);
        bj.num("committed", b.committed);
        bj.num("dup", b.dup);
        bj.num("stale", b.stale);
        bj.num("cancelled_arrived", b.cancelled_arrived);
        bj.num("abandoned", b.abandoned);
        bj.num("failed_hash", b.failed_hash);
        bj.num("unsolicited", b.unsolicited);
        bj.num("evicted_unread", b.evicted_unread);
        bj.num("read_by_players", b.read_by_players);
        bj.num("wrong_served", b.wrong_served);
        j.raw("bytes", &bj.finish());
        j.f64("dup_pct", self.dup_pct());
        j.f64("waste_pct", self.waste_pct());
        j.f64("cancelled_arrived_pct", self.cancelled_arrived_pct());
        let m = &self.memory;
        let mut mj = Json::obj();
        mj.num("cap_slabs", m.cap_slabs);
        mj.num("emergency_slabs", m.emergency_slabs);
        mj.num("peak_held_slabs", m.peak_held_slabs);
        mj.num("peak_store_slabs", m.peak_store_slabs);
        mj.num("peak_partials", m.peak_partials);
        // Only when a burst moved the cap, so reports without one stay as they were.
        if m.peak_cap_slabs != m.cap_slabs || m.final_cap_slabs != m.cap_slabs {
            mj.num("peak_cap_slabs", m.peak_cap_slabs);
            mj.num("final_cap_slabs", m.final_cap_slabs);
        }
        j.raw("memory", &mj.finish());
        let r = &self.readers;
        let mut rj = Json::obj();
        rj.num("stalls", r.stalls);
        rj.num("stall_time_us", r.stall_time);
        rj.num("max_wait_us", r.max_wait);
        rj.num("evicted_in_use", r.evicted_in_use);
        j.raw("readers", &rj.finish());
        j.num("fails", self.fails.len());
        let c = &self.commands;
        let mut cj = Json::obj();
        cj.num("requests", c.requests);
        cj.num("critical_requests", c.critical_requests);
        cj.num("retract_free", c.retract_free);
        cj.num("retract_late", c.retract_late);
        cj.num("cancel_sent", c.cancel_sent);
        cj.num("cancel_unsent", c.cancel_unsent);
        cj.num("publishes", c.publishes);
        cj.num("resets", c.resets);
        cj.num("evicts", c.evicts);
        cj.num("disconnects", c.disconnects);
        cj.num("discovers", c.discovers);
        j.raw("commands", &cj.finish());
        let t = &self.turnover;
        let mut tj = Json::obj();
        tj.f64("shortfall_pct", self.throughput_shortfall_pct());
        tj.num("head_wait_p90_us", self.head_wait_stats(0).p90);
        tj.f64("peak_verified_ahead_mib", self.peak_verified_ahead_mib());
        tj.num("peak_connected", self.peak_connected());
        tj.num("dials", self.dials);
        tj.num("slow_drops", t.slow_drops);
        tj.num("rescue_retracts", t.rescue_retracts);
        tj.num("rescue_dups", t.rescue_dups);
        j.raw("throughput", &tj.finish());
        j.finish()
    }
}

fn latency_json(l: &LatencyStats) -> String {
    let mut j = Json::obj();
    j.num("count", l.count);
    j.num("p50_us", l.p50);
    j.num("p90_us", l.p90);
    j.num("p99_us", l.p99);
    j.num("max_us", l.max);
    j.num("mean_us", l.mean);
    j.finish()
}

fn json_str_array(v: &[String]) -> String {
    let mut o = String::from("[");
    for (i, s) in v.iter().enumerate() {
        if i > 0 {
            o.push(',');
        }
        o.push_str(&json_escape(s));
    }
    o.push(']');
    o
}

pub(crate) fn json_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(o, "\\u{:04x}", c as u32);
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// Minimal JSON object writer.
pub(crate) struct Json {
    s: String,
    first: bool,
}

impl Json {
    pub(crate) fn obj() -> Self {
        Self {
            s: String::from("{"),
            first: true,
        }
    }
    fn key(&mut self, k: &str) {
        if !self.first {
            self.s.push(',');
        }
        self.first = false;
        self.s.push_str(&json_escape(k));
        self.s.push(':');
    }
    pub(crate) fn num(&mut self, k: &str, v: impl std::fmt::Display) {
        self.key(k);
        let _ = write!(self.s, "{v}");
    }
    pub(crate) fn f64(&mut self, k: &str, v: f64) {
        self.key(k);
        if v.is_finite() {
            let _ = write!(self.s, "{v:.4}");
        } else {
            self.s.push_str("null");
        }
    }
    pub(crate) fn str(&mut self, k: &str, v: &str) {
        self.key(k);
        self.s.push_str(&json_escape(v));
    }
    pub(crate) fn opt_str(&mut self, k: &str, v: Option<&str>) {
        self.key(k);
        match v {
            Some(v) => self.s.push_str(&json_escape(v)),
            None => self.s.push_str("null"),
        }
    }
    pub(crate) fn raw(&mut self, k: &str, v: &str) {
        self.key(k);
        self.s.push_str(v);
    }
    pub(crate) fn finish(mut self) -> String {
        self.s.push('}');
        self.s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_nearest_rank() {
        let l = LatencyStats::from_samples((1..=10).collect());
        assert_eq!(
            (l.p50, l.p90, l.p99, l.max, l.mean, l.count),
            (5, 9, 10, 10, 5, 10)
        );
        let l = LatencyStats::from_samples(vec![7]);
        assert_eq!((l.p50, l.p90, l.max), (7, 7, 7));
        assert_eq!(LatencyStats::from_samples(vec![]), LatencyStats::default());
        let l = LatencyStats::from_samples(vec![30, 10, 20]);
        assert_eq!((l.p50, l.p90), (20, 30));
    }

    #[test]
    fn json_escapes() {
        assert_eq!(json_escape("a\"b\\c\n"), "\"a\\\"b\\\\c\\n\"");
        let mut j = Json::obj();
        j.num("a", 1);
        j.str("b", "x");
        j.f64("c", f64::NAN);
        assert_eq!(j.finish(), "{\"a\":1,\"b\":\"x\",\"c\":null}");
    }
}
