//! Preset scenarios from DESIGN §13.3, shared by the scenario tests and benches.
//! Every random choice (seek offsets, holdings, peer mixes) is drawn from the seed
//! when the scenario is built, so it does not depend on the scheduler's behaviour.

use rand::rngs::SmallRng;
use rand::{RngExt, SeedableRng};
use seedpipe_types::{Tick, ticks};

use crate::sim::mix_seed;
use crate::spec::{
    Action, ChokePolicy, Flap, Holdings, Jitter, KIB, MIB, PeerSpec, PlaySpec, Scenario, SeekStyle,
};

const GIB: u64 = 1024 * MIB;

fn rng(seed: u64, stream: u64) -> SmallRng {
    SmallRng::seed_from_u64(mix_seed(seed, stream))
}

/// `s` with every fast-seeder behaviour of the scheduler switched off: the
/// bandwidth-relative slow rule (`slow_ratio` infinite), the head rescue
/// (`head_rescue_pieces` 0), the slow-start drain rule (`slow_start_drain`
/// 0), turnover (`without_turnover`), the bulk
/// readahead share (R2b, `bulk_readahead_share` equal to `readahead_share`),
/// the seek switches (`without_seek_fixes`) and the burst gates
/// (`SchedConfig::without_burst_gate`; 0.7.0 had no burst). The scheduler
/// then makes
/// exactly the 0.7.0 decisions (`tests/sim.rs`
/// `legacy_switches_reproduce_0_7_0`).
pub fn legacy(s: Scenario) -> Scenario {
    let mut s = without_seek_fixes(without_turnover(s));
    s.sched = s.sched.without_burst_gate();
    s.sched.slow_ratio = f64::INFINITY;
    s.sched.head_rescue_pieces = 0;
    s.sched.slow_start_drain = 0.0;
    s.sched.bulk_readahead_share = s.sched.readahead_share;
    s
}

/// `s` with the seek switches off (`SchedConfig::without_seek_fixes`): the
/// scheduler before the seek fixes.
pub fn without_seek_fixes(mut s: Scenario) -> Scenario {
    s.sched = s.sched.without_seek_fixes();
    s
}

/// `s` with turnover toward fast seeders switched off (`turnover_slow_frac`
/// and `turnover_slow_floor` 0): only useless peers are ever replaced.
pub fn without_turnover(mut s: Scenario) -> Scenario {
    s.sched.turnover_slow_frac = 0.0;
    s.sched.turnover_slow_floor = 0;
    s
}

/// The §12 sim reference swarm: `n` have-all seeders at 5 MB/s with 50 ms RTT.
pub fn reference_seeders(s: Scenario, n: u64) -> Scenario {
    let mut s = s;
    for i in 0..n {
        let p = PeerSpec::seeder(5_000_000, ticks::ms(50))
            .jitter(Jitter::Exp {
                mean: ticks::ms(2),
                cap: ticks::ms(20),
            })
            .join_at(ticks::ms(10 * i));
        s = s.peer(p);
    }
    s
}

/// Seeks at random offsets in `0..max_off`: `fast` of them 1 s apart, then `slow`
/// of them `slow_gap` apart, starting at `start`. Returns the end time.
fn add_seeks(
    mut s: Scenario,
    seed: u64,
    start: Tick,
    max_off: u64,
    fast: u32,
    slow: u32,
    slow_gap: Tick,
) -> (Scenario, Tick) {
    let mut r = rng(seed, 7);
    let mut t = start;
    for k in 0..fast + slow {
        let off = r.random_range(0..max_off);
        s = s.at(t, Action::Seek { player: 0, off });
        t += if k < fast { ticks::secs(1) } else { slow_gap };
    }
    (s, t)
}

/// `sim_seek_storm`: 8 seeders × 5 MB/s, 50 ms RTT, 2 MiB pieces, 64 MiB cap,
/// one 8 Mbit/s player, 24 seeks (12 at 1 s spacing, 12 at 4 s).
pub fn seek_storm(seed: u64) -> Scenario {
    let file = 2 * GIB;
    let s = Scenario::new("sim_seek_storm", seed, 2 * MIB as u32, &[file]).cap(64 * MIB);
    let s = reference_seeders(s, 8)
        .player(PlaySpec::player(1_000_000))
        .at(
            ticks::secs(1),
            Action::Open {
                player: 0,
                file: 0,
                off: 0,
            },
        );
    let (s, end) = add_seeks(
        s,
        seed,
        ticks::secs(5),
        file - 4 * MIB,
        12,
        12,
        ticks::secs(4),
    );
    s.duration(end + ticks::secs(3))
}

/// `sim_dup_pct`: a heterogeneous swarm (rates 0.3–8 MB/s, RTT 20–200 ms, heavy
/// jitter, two peers that choke on and off): sequential playback, then seeks.
pub fn dup_mixed(seed: u64) -> Scenario {
    let file = 2 * GIB;
    let mut r = rng(seed, 11);
    let mut s = Scenario::new("sim_dup_pct", seed, 2 * MIB as u32, &[file]).cap(64 * MIB);
    for i in 0..10u64 {
        let rate = r.random_range(300_000..8_000_000);
        let rtt = ticks::ms(r.random_range(20..200));
        let mut p = PeerSpec::seeder(rate, rtt)
            .jitter(Jitter::Exp {
                mean: ticks::ms(10),
                cap: ticks::ms(200),
            })
            .join_at(ticks::ms(50 * i));
        if i < 2 {
            p = p.flap(Flap {
                mean_unchoked: ticks::secs(8),
                mean_choked: ticks::secs(2),
            });
        }
        s = s.peer(p);
    }
    s = s.player(PlaySpec::player(1_000_000)).at(
        ticks::secs(1),
        Action::Open {
            player: 0,
            file: 0,
            off: 0,
        },
    );
    let (s, end) = add_seeks(
        s,
        seed,
        ticks::secs(30),
        file - 4 * MIB,
        0,
        8,
        ticks::secs(6),
    );
    s.duration(end + ticks::secs(5))
}

/// `sim_large_pieces_small_cap`: 16 MiB pieces with a 32 MiB cap.
pub fn large_pieces_small_cap(seed: u64) -> Scenario {
    let file = GIB;
    let s =
        Scenario::new("sim_large_pieces_small_cap", seed, 16 * MIB as u32, &[file]).cap(32 * MIB);
    let s = reference_seeders(s, 8)
        .player(PlaySpec::player(2_000_000))
        .at(
            ticks::secs(1),
            Action::Open {
                player: 0,
                file: 0,
                off: 0,
            },
        );
    let (s, end) = add_seeks(
        s,
        seed,
        ticks::secs(20),
        file - 32 * MIB,
        0,
        6,
        ticks::secs(8),
    );
    s.duration(end + ticks::secs(5))
}

/// `sim_fifo_peers_ignore_cancel`: the seek storm against peers that serve FIFO and
/// ignore Cancel (no BEP 6, so no Reject either).
pub fn fifo_ignore_cancel(seed: u64) -> Scenario {
    let file = 2 * GIB;
    let mut s = Scenario::new(
        "sim_fifo_peers_ignore_cancel",
        seed,
        2 * MIB as u32,
        &[file],
    )
    .cap(64 * MIB);
    for i in 0..8u64 {
        s = s.peer(
            PeerSpec::seeder(5_000_000, ticks::ms(50))
                .jitter(Jitter::Exp {
                    mean: ticks::ms(2),
                    cap: ticks::ms(20),
                })
                .ignores_cancel()
                .join_at(ticks::ms(10 * i)),
        );
    }
    s = s.player(PlaySpec::player(1_000_000)).at(
        ticks::secs(1),
        Action::Open {
            player: 0,
            file: 0,
            off: 0,
        },
    );
    let (s, end) = add_seeks(
        s,
        seed,
        ticks::secs(5),
        file - 4 * MIB,
        8,
        8,
        ticks::secs(3),
    );
    s.duration(end + ticks::secs(3))
}

/// Pieces nobody (or only a dead peer) has in [`zero_holders`] / [`dead_holder`].
pub const HOLE: std::ops::Range<u32> = 300..320;
/// When the player seeks into [`HOLE`].
pub const HOLE_SEEK_AT: Tick = ticks::secs(10);

fn hole_scenario(name: &str, seed: u64) -> Scenario {
    let file = GIB;
    let mut s = Scenario::new(name, seed, 2 * MIB as u32, &[file]).cap(64 * MIB);
    for i in 0..6u64 {
        s = s.peer(
            PeerSpec::seeder(5_000_000, ticks::ms(50))
                .holdings(Holdings::AllExcept(vec![HOLE]))
                .join_at(ticks::ms(10 * i)),
        );
    }
    let off = HOLE.start as u64 * 2 * MIB + 300 * KIB;
    let dur = HOLE_SEEK_AT + s.stall_timeout() + ticks::secs(5);
    s.player(PlaySpec::player(1_000_000))
        .at(
            ticks::secs(1),
            Action::Open {
                player: 0,
                file: 0,
                off: 0,
            },
        )
        .at(HOLE_SEEK_AT, Action::Seek { player: 0, off })
        .duration(dur)
}

/// `sim_zero_holders_fails_in_bound`: the player seeks into pieces no peer has.
pub fn zero_holders(seed: u64) -> Scenario {
    hole_scenario("sim_zero_holders_fails_in_bound", seed)
}

/// Like [`zero_holders`], but one connected, unchoking peer has the pieces and never
/// sends a byte.
pub fn dead_holder(seed: u64) -> Scenario {
    hole_scenario("sim_dead_holder_fails_in_bound", seed).peer(
        PeerSpec::seeder(5_000_000, ticks::ms(50))
            .holdings(Holdings::Pieces(vec![HOLE]))
            .dead(),
    )
}

/// Randomized mix for multi-seed runs: piece sizes 256 KiB–16 MiB, 1–3 files,
/// 3–12 peers of every kind (slow, jittery, partial, flapping, leaving, FIFO,
/// corrupt, dead, found by discovery), 1–3 players seeking, pausing and closing, and
/// cross-torrent memory pressure. Peer 0 is always an honest, fast seeder that never
/// leaves, so every piece always has a working holder.
pub fn random_mix(seed: u64) -> Scenario {
    let mut r = rng(seed, 42);
    let piece_len = [
        256 * KIB,
        512 * KIB,
        MIB,
        2 * MIB,
        4 * MIB,
        8 * MIB,
        16 * MIB,
    ][r.random_range(0..7)];
    let nfiles = r.random_range(1..=3);
    let files: Vec<u64> = (0..nfiles)
        .map(|_| r.random_range(40 * MIB..600 * MIB) + r.random_range(0..piece_len))
        .collect();
    let total: u64 = files.iter().sum();
    let npieces = total.div_ceil(piece_len) as u32;
    // R3: the engine raises the cap to at least 4 pieces.
    let cap = [16 * MIB, 32 * MIB, 64 * MIB, 96 * MIB][r.random_range(0..4)].max(4 * piece_len);
    let duration = ticks::secs(20);
    let mut s = Scenario::new("sim_random_mix", seed, piece_len as u32, &files)
        .cap(cap)
        .duration(duration);

    let peer0_rate = r.random_range(4_000_000..8_000_000);
    s = s.peer(
        PeerSpec::seeder(peer0_rate, ticks::ms(r.random_range(10..120))).fast(r.random_bool(0.7)),
    );
    let npeers = r.random_range(2..12);
    for _ in 0..npeers {
        let rate = if r.random_bool(0.05) {
            0
        } else {
            r.random_range(100_000..8_000_000)
        };
        let rtt = ticks::ms(r.random_range(10..300));
        let jitter = match r.random_range(0..4) {
            0 => Jitter::None,
            1 => Jitter::Uniform {
                max: ticks::ms(r.random_range(1..30)),
            },
            2 => Jitter::Exp {
                mean: ticks::ms(r.random_range(1..40)),
                cap: ticks::ms(500),
            },
            _ => Jitter::Histogram(vec![
                (ticks::ms(5), 70),
                (ticks::ms(30), 25),
                (ticks::ms(300), 5),
            ]),
        };
        let holdings = match r.random_range(0..4) {
            0 | 1 => Holdings::All,
            2 => Holdings::Fraction(r.random_range(0.3..0.95)),
            _ => {
                let a = r.random_range(0..npieces);
                let b = (a + r.random_range(1..npieces.max(2))).min(npieces);
                Holdings::AllExcept(vec![a..b])
            }
        };
        let mut p = PeerSpec::seeder(rate, rtt)
            .jitter(jitter)
            .fast(r.random_bool(0.6))
            .holdings(holdings)
            .reqq(r.random_range(16..=250))
            .join_at(ticks::ms(r.random_range(0..5000)));
        if r.random_bool(0.2) {
            p = p.leave_at(ticks::ms(r.random_range(3000..18_000)));
            if r.random_bool(0.5) {
                p = p.rejoin_after(ticks::ms(r.random_range(500..5000)));
            }
        }
        if r.random_bool(0.2) {
            let up = ticks::ms(r.random_range(1000..10_000));
            let down = ticks::ms(r.random_range(200..4000));
            p = p.flap(Flap {
                mean_unchoked: up,
                mean_choked: down,
            });
        }
        if r.random_bool(0.15) {
            p = p.ignores_cancel();
        }
        if r.random_bool(0.1) {
            p = p.corrupt(r.random_range(0.05..=1.0));
        }
        if r.random_bool(0.1) {
            p = p.join_on_discover();
        }
        s = s.peer(p);
    }
    // Partial peers complete a few pieces along the way.
    for _ in 0..r.random_range(0..10) {
        let peer = r.random_range(1..=npeers) as u32;
        let piece = r.random_range(0..npieces);
        s = s.at(
            ticks::ms(r.random_range(0..duration / 1000)),
            Action::Have { peer, piece },
        );
    }

    let nplayers = r.random_range(1..=3u32);
    for pl in 0..nplayers {
        let spec = if r.random_bool(0.1) {
            PlaySpec::download()
        } else {
            let bitrate = r.random_range(300_000..(peer0_rate / 2 / nplayers as u64).max(400_000));
            let mut p = PlaySpec::player(bitrate);
            if r.random_bool(0.3) {
                p = p.seek_style(SeekStyle::OpenThenClose);
            }
            if r.random_bool(0.5) {
                p = p.announce_bitrate();
            }
            p
        };
        s = s.player(spec);
        let file = r.random_range(0..nfiles) as u32;
        let flen = files[file as usize];
        let mut t = ticks::ms(r.random_range(200..3000));
        s = s.at(
            t,
            Action::Open {
                player: pl,
                file,
                off: r.random_range(0..flen) / 4,
            },
        );
        for _ in 0..r.random_range(0..8) {
            t += ticks::ms(r.random_range(300..4000));
            if t >= duration {
                break;
            }
            let a = match r.random_range(0..10) {
                0..=5 => Action::Seek {
                    player: pl,
                    off: r.random_range(0..flen),
                },
                6 => Action::Pause { player: pl },
                7 => Action::Resume { player: pl },
                8 => Action::Close { player: pl },
                _ => Action::Open {
                    player: pl,
                    file: r.random_range(0..nfiles) as u32,
                    off: 0,
                },
            };
            s = s.at(t, a);
        }
    }
    for _ in 0..r.random_range(0..4) {
        let slabs = r.random_range(16..256);
        s = s.at(
            ticks::ms(r.random_range(2000..duration / 1000)),
            Action::Pressure { slabs },
        );
    }
    s
}

/// The real-swarm mix behind the download scenarios: 2 GiB, 256 KiB pieces,
/// 64 MiB cap, one 25 MB/s peer, one 7 MB/s, thirteen slow ones with long RTTs.
fn small_piece_swarm(name: &str, seed: u64) -> Scenario {
    let file = 2 * GIB;
    let mut r = rng(seed, 13);
    let mut s = Scenario::new(name, seed, 256 * KIB as u32, &[file]).cap(64 * MIB);
    let fast = [25_000_000u64, 7_000_000];
    for i in 0..15u64 {
        let rate = fast
            .get(i as usize)
            .copied()
            .unwrap_or_else(|| r.random_range(100_000..800_000));
        let rtt = ticks::ms(r.random_range(30..600));
        let p = PeerSpec::seeder(rate, rtt)
            .jitter(Jitter::Exp {
                mean: ticks::ms(10),
                cap: ticks::ms(200),
            })
            .join_at(ticks::ms(100 * i));
        s = s.peer(p);
    }
    s
}

/// `sim_seq_download`: a download that reads flat out (the bench's sequential
/// read) on the real-swarm mix.
pub fn seq_download_small_pieces(seed: u64) -> Scenario {
    small_piece_swarm("sim_seq_download", seed)
        .player(PlaySpec::download())
        .at(
            ticks::secs(1),
            Action::Open {
                player: 0,
                file: 0,
                off: 0,
            },
        )
        .duration(ticks::secs(60))
}

/// `sim_parallel_download`: the bench's two parallel flat-out reads, at 20% and
/// 45% of the file, on the same swarm.
pub fn parallel_download_small_pieces(seed: u64) -> Scenario {
    let file = 2 * GIB;
    small_piece_swarm("sim_parallel_download", seed)
        .player(PlaySpec::download())
        .player(PlaySpec::download())
        .at(
            ticks::secs(1),
            Action::Open {
                player: 0,
                file: 0,
                off: file / 100 * 20,
            },
        )
        .at(
            ticks::secs(1),
            Action::Open {
                player: 1,
                file: 0,
                off: file / 100 * 45,
            },
        )
        .duration(ticks::secs(60))
}

/// `sim_slow_swarm`: the Android TV case. A 4K stream (2.5 MB/s) from a swarm that
/// barely keeps up (about 3.2 MB/s): two moderate peers and eight slow ones, some
/// flapping. With download close to the bitrate, a larger cache must not starve
/// the bytes the player needs next.
pub fn slow_swarm(seed: u64, cap: u64) -> Scenario {
    let file = 4 * GIB;
    let mut r = rng(seed, 21);
    let mut s = Scenario::new("sim_slow_swarm", seed, 4 * MIB as u32, &[file]).cap(cap);
    // About 2.8 MB/s in all against a 2.5 MB/s stream, as measured on the TV: a few
    // moderate peers, many slow ones, half of them choking now and then, and long
    // latency spikes (the TV saw hundreds of request timeouts).
    for i in 0..12u64 {
        let (rate, rtt) = if i < 2 {
            (r.random_range(500_000..700_000), r.random_range(40..80))
        } else {
            (r.random_range(150_000..260_000), r.random_range(80..300))
        };
        let mut p = PeerSpec::seeder(rate, ticks::ms(rtt))
            .jitter(Jitter::Histogram(vec![
                (ticks::ms(20), 90),
                (ticks::ms(150), 9),
                (ticks::ms(800), 1),
            ]))
            .join_at(ticks::ms(100 * i));
        if i % 2 == 1 {
            p = p.flap(Flap {
                mean_unchoked: ticks::secs(15),
                mean_choked: ticks::secs(5),
            });
        }
        s = s.peer(p);
    }
    s.player(PlaySpec::player(2_500_000))
        .at(
            ticks::secs(1),
            Action::Open {
                player: 0,
                file: 0,
                off: 0,
            },
        )
        .duration(ticks::secs(180))
}

/// One head-of-line swarm (the real-swarm stall behind the fast-seeder work): a
/// 4 GiB file with 256 KiB pieces read flat out from 1 s by many slow peers and
/// a few fast seeders.
struct HolMix {
    name: &'static str,
    cap: u64,
    peer_cap: Option<usize>,
    /// Slow peers connected from the start (joining in the first 2 s).
    slow: u64,
    /// Fast seeders connected after every slow one (joining at 2-3 s).
    fast: u64,
    /// Slow peers in the standby pool.
    pool_slow: u64,
    /// Fast seeders in the standby pool, at random places in it.
    pool_fast: u64,
    slow_rate: (u64, u64),
    fast_rate: (u64, u64),
    fast_rtt_ms: (u64, u64),
    duration: Tick,
}

impl HolMix {
    fn build(&self, seed: u64) -> Scenario {
        let mut r = rng(seed, 31);
        let mut s = Scenario::new(self.name, seed, 256 * KIB as u32, &[4 * GIB]).cap(self.cap);
        s.peer_cap = self.peer_cap;
        for i in 0..self.slow {
            let p = self.slow_peer(&mut r, i);
            s = s.peer(p.join_at(ticks::ms(r.random_range(0..2000))));
        }
        for _ in 0..self.fast {
            let p = self.fast_peer(&mut r);
            s = s.peer(p.join_at(ticks::ms(r.random_range(2000..3000))));
        }
        // The book as the engine fills it: every seeder claimed as one (the
        // PEX seed flag), a quarter of the rest stale, the fast seeders
        // anywhere among them.
        let mut pool: Vec<PeerSpec> = (0..self.pool_slow)
            .map(|i| {
                let p = self.slow_peer(&mut r, self.slow + i).standby();
                if i % 4 == 3 { p.unreachable() } else { p }
            })
            .collect();
        for _ in 0..self.pool_fast {
            let at = r.random_range(0..=pool.len());
            pool.insert(at, self.fast_peer(&mut r).standby());
        }
        for p in pool {
            s = s.peer(if matches!(p.holdings, Holdings::All) {
                p.seed_hint()
            } else {
                p
            });
        }
        s.player(PlaySpec::download())
            .at(
                ticks::secs(1),
                Action::Open {
                    player: 0,
                    file: 0,
                    off: 0,
                },
            )
            .duration(self.duration)
    }

    /// slow_swarm's jitter, long RTTs; every third holds only part of the file,
    /// every tenth chokes us now and then.
    fn slow_peer(&self, r: &mut SmallRng, i: u64) -> PeerSpec {
        let rate = r.random_range(self.slow_rate.0..self.slow_rate.1);
        let mut p = PeerSpec::seeder(rate, ticks::ms(r.random_range(100..600))).jitter(
            Jitter::Histogram(vec![
                (ticks::ms(20), 90),
                (ticks::ms(150), 9),
                (ticks::ms(800), 1),
            ]),
        );
        if i % 3 == 2 {
            p = p.holdings(Holdings::Fraction(r.random_range(0.3..0.95)));
        }
        if i % 10 == 9 {
            p = p.flap(Flap {
                mean_unchoked: ticks::secs(15),
                mean_choked: ticks::secs(5),
            });
        }
        p
    }

    fn fast_peer(&self, r: &mut SmallRng) -> PeerSpec {
        let rate = r.random_range(self.fast_rate.0..self.fast_rate.1);
        let rtt = r.random_range(self.fast_rtt_ms.0..self.fast_rtt_ms.1);
        PeerSpec::seeder(rate, ticks::ms(rtt)).jitter(Jitter::Exp {
            mean: ticks::ms(2),
            cap: ticks::ms(20),
        })
    }
}

const HOL_SLOW: (u64, u64) = (100_000, 400_000);
const HOL_FAST: (u64, u64) = (8_000_000, 12_000_000);

/// `sim_hol_connected`: 116 slow peers and 4 fast seeders, all connected (the
/// fast ones last), 64 MiB cap, 30 s. Isolates the fill-side slow rule and head
/// rescue from turnover: slow peers take head blocks and the reader waits on
/// them. (With 76 slow peers the 0.7.0 scheduler stalled only for 5-10 s and
/// then used the fast seeders at about half their rate; 116 makes the stall
/// last, as on the real swarm.)
pub fn hol_connected(seed: u64) -> Scenario {
    HolMix {
        name: "sim_hol_connected",
        cap: 64 * MIB,
        peer_cap: None,
        slow: 116,
        fast: 4,
        pool_slow: 0,
        pool_fast: 0,
        slow_rate: HOL_SLOW,
        fast_rate: HOL_FAST,
        fast_rtt_ms: (30, 80),
        duration: ticks::secs(30),
    }
    .build(seed)
}

/// `sim_hol_desktop`: the desktop profile at its 80-peer target, filled with slow
/// peers; the pool holds 40 more slow ones and 4 hinted fast seeders. 64 MiB, 90 s.
pub fn hol_desktop(seed: u64) -> Scenario {
    HolMix {
        name: "sim_hol_desktop",
        cap: 64 * MIB,
        peer_cap: Some(80),
        slow: 80,
        fast: 0,
        pool_slow: 120,
        pool_fast: 4,
        slow_rate: HOL_SLOW,
        fast_rate: HOL_FAST,
        fast_rtt_ms: (30, 80),
        duration: ticks::secs(150),
    }
    .build(seed)
}

/// `sim_hol_tv`: the TV profile (40 peers, 32 MiB, one hash thread) filled with
/// slow peers; the pool holds 30 more slow ones and 3 hinted 3-5 MB/s seeders.
/// 120 s.
pub fn hol_tv(seed: u64) -> Scenario {
    let mut s = HolMix {
        name: "sim_hol_tv",
        cap: 32 * MIB,
        peer_cap: Some(40),
        slow: 40,
        fast: 0,
        pool_slow: 60,
        pool_fast: 3,
        slow_rate: HOL_SLOW,
        fast_rate: (3_000_000, 5_000_000),
        fast_rtt_ms: (40, 120),
        duration: ticks::secs(120),
    }
    .build(seed)
    .sched_config(seedpipe_sched::SchedConfig::tv());
    s.hash.pool_threads = 1;
    s
}

/// `sim_uniform_slow_capped`: 30 connected peers and 40 in the pool, all at
/// 0.2-0.4 MB/s. Nobody is much faster than anyone else, so replacing peers can
/// only cost; it bounds the churn of the absolute slow floor. 64 MiB, 90 s.
pub fn uniform_slow_capped(seed: u64) -> Scenario {
    HolMix {
        name: "sim_uniform_slow_capped",
        cap: 64 * MIB,
        peer_cap: Some(30),
        slow: 30,
        fast: 0,
        pool_slow: 40,
        pool_fast: 0,
        slow_rate: (200_000, 400_000),
        fast_rate: HOL_FAST,
        fast_rtt_ms: (30, 80),
        duration: ticks::secs(90),
    }
    .build(seed)
}

/// The stream bitrate of `long_tail_tv`, in bytes/s (55 Mbit/s).
pub const LONG_TAIL_BITRATE: u64 = 6_875_000;

/// `sim_long_tail_tv`: a 55 Mbit/s player on the TV profile at its 40-peer
/// target with a 192 MiB cache and 4 MiB pieces, in a long-tailed swarm (a
/// field report: 40 peers, a steady 40 Mbit/s on such a stream). Of every 100
/// peers 80 give 20-120 kB/s, 15 give 120-400 kB/s, 4 give 0.5-1.2 MB/s and
/// one gives 2-4 MB/s; 40 are connected from the start and 300 wait in the
/// book, a quarter of them unreachable, none hinted. The best 40 offer three
/// times the bitrate and the first 40 about as much as it. Charged with a
/// whole 4 MiB piece, most of them are too slow for any of the readahead
/// (`slow_share_bytes`), and turnover has to replace the ones the fill still
/// passes over though they never show a saturated rate. 900 s.
pub fn long_tail_tv(seed: u64) -> Scenario {
    const CLASSES: [(u32, (u64, u64)); 4] = [
        (80, (20_000, 120_000)),
        (15, (120_000, 400_000)),
        (4, (500_000, 1_200_000)),
        (1, (2_000_000, 4_000_000)),
    ];
    let cap = 40;
    let mut r = rng(seed, 47);
    let mut peer = |i: u64| {
        let roll = r.random_range(0..100);
        let mut acc = 0;
        let class = CLASSES
            .iter()
            .position(|c| {
                acc += c.0;
                roll < acc
            })
            .unwrap_or(0);
        let (lo, hi) = CLASSES[class].1;
        let mut p = PeerSpec::seeder(r.random_range(lo..hi), ticks::ms(r.random_range(40..500)))
            .jitter(Jitter::Histogram(vec![
                (ticks::ms(20), 90),
                (ticks::ms(150), 9),
                (ticks::ms(800), 1),
            ]));
        if class == 0 && i % 3 == 2 {
            p = p.holdings(Holdings::Fraction(r.random_range(0.3..0.95)));
        }
        if i % 10 == 9 {
            p = p.flap(Flap {
                mean_unchoked: ticks::secs(15),
                mean_choked: ticks::secs(5),
            });
        }
        let join = ticks::ms(r.random_range(0..3000));
        p.join_at(join)
    };
    let mut s = Scenario::new("sim_long_tail_tv", seed, 4 * MIB as u32, &[16 * GIB])
        .cap(192 * MIB)
        .peer_cap(cap);
    s.replace_dials = 3;
    for i in 0..cap as u64 {
        s = s.peer(peer(i));
    }
    for i in 0..300 {
        let p = peer(cap as u64 + i).standby();
        s = s.peer(if i % 4 == 3 { p.unreachable() } else { p });
    }
    let mut s = s
        .player(PlaySpec::player(LONG_TAIL_BITRATE))
        .at(
            ticks::secs(1),
            Action::Open {
                player: 0,
                file: 0,
                off: 0,
            },
        )
        .duration(ticks::secs(900))
        .sched_config(seedpipe_sched::SchedConfig::tv());
    s.hash.pool_threads = 1;
    s
}

/// `sim_burst_shrink`: the cache burst (DESIGN §6.4) growing and shrinking
/// under two readers. A download reads file 0 flat out (download-bound: the
/// cap bursts from 32 MiB toward 128 MiB) while a 2 MB/s player plays file 1;
/// 8 seeders × 5 MB/s. At 20 s the platform takes the allowance back (the cap
/// must shrink at once), at 26 s gives it again, at 40 s the download closes
/// (the cap must be back at 32 MiB about 10 s later). The player must never
/// stall, and the cap must bound what is held at every moment.
pub fn burst_shrink(seed: u64) -> Scenario {
    let mut s = Scenario::new("sim_burst_shrink", seed, 2 * MIB as u32, &[2 * GIB, GIB])
        .cap(32 * MIB)
        .burst(128 * MIB)
        .duration(ticks::secs(60));
    // This tests the burst's grow and shrink mechanics. The 8 equal seeders
    // keep every peer at depth, so `burst_need_room` would (rightly: the
    // download reads the same, 1587 vs 1589 MB over 15 seeds) never let it
    // grow.
    s.sched.burst_need_room = 0;
    reference_seeders(s, 8)
        .player(PlaySpec::download())
        .player(PlaySpec::player(2_000_000))
        .at(
            ticks::secs(1),
            Action::Open {
                player: 0,
                file: 0,
                off: 0,
            },
        )
        .at(
            ticks::secs(1),
            Action::Open {
                player: 1,
                file: 1,
                off: 0,
            },
        )
        .at(ticks::secs(20), Action::BurstLimit { bytes: 32 * MIB })
        .at(ticks::secs(26), Action::BurstLimit { bytes: 128 * MIB })
        .at(ticks::secs(40), Action::Close { player: 0 })
}

/// `sim_paced_tv_bursty`: a player-paced reader on the TV profile (32 MiB)
/// on a swarm that comes and goes. A 20 Mbit/s player (2.5 MB/s, buffering
/// 10 s itself) plays one file from 8 seeders at 1.25 MB/s each (10 MB/s
/// together); from 30 s on, the whole swarm stalls (every seeder at 10 KB/s)
/// for 15-30 s at a time, with 25-45 s at full rate between. Supply averages
/// about twice the bitrate, so only how far the cache reads ahead during the
/// fast spells decides whether a stall reaches the screen. 240 s.
pub fn paced_tv_bursty(seed: u64) -> Scenario {
    const SEEDERS: u32 = 8;
    const RATE: u64 = 1_250_000;
    let mut r = rng(seed, 61);
    let mut s = Scenario::new("sim_paced_tv_bursty", seed, 2 * MIB as u32, &[8 * GIB])
        .cap(32 * MIB)
        .sched_config(seedpipe_sched::SchedConfig::tv())
        .duration(ticks::secs(240));
    s.hash.pool_threads = 1;
    for i in 0..SEEDERS {
        let rtt = ticks::ms(r.random_range(40..150));
        let p = PeerSpec::seeder(RATE, rtt)
            .jitter(Jitter::Exp {
                mean: ticks::ms(5),
                cap: ticks::ms(50),
            })
            .join_at(ticks::ms(100 * u64::from(i)));
        s = s.peer(p);
    }
    s = s.player(PlaySpec::player(2_500_000)).at(
        ticks::secs(1),
        Action::Open {
            player: 0,
            file: 0,
            off: 0,
        },
    );
    let mut t = ticks::secs(30);
    while t < s.duration {
        let stall = ticks::secs(r.random_range(15..=30));
        for peer in 0..SEEDERS {
            s = s.at(t, Action::SetRate { peer, rate: 10_000 });
            s = s.at(t + stall, Action::SetRate { peer, rate: RATE });
        }
        t += stall + ticks::secs(r.random_range(25..=45));
    }
    s
}

/// One seek-bench swarm (the RT-G2 seek runs behind the seek switches): a
/// 4 GiB file with 256 KiB pieces, many slow peers and a few faster ones
/// behind our own download link, read the way the bench does: the first
/// 16 MiB, then 16 back-to-back 4 MiB ranges at random offsets.
struct SeekMix {
    name: &'static str,
    slow: u64,
    mid: u64,
    fast: u64,
    downlink: u64,
    tv: bool,
}

impl SeekMix {
    fn build(&self, seed: u64, closed: bool) -> Scenario {
        let file = 4 * GIB;
        let mut r = rng(seed, 51);
        let mut s = Scenario::new(self.name, seed, 256 * KIB as u32, &[file]).cap(64 * MIB);
        let n = self.slow + self.mid + self.fast;
        for i in 0..n {
            // Mostly 0.1-0.35 MB/s, as the box saw them (top-12 median 320
            // KB/s, p90 1.2 MB/s); every third slow peer holds part of the
            // file.
            let (rate, rtt, jitter) = if i < self.slow {
                let j = Jitter::Histogram(vec![
                    (ticks::ms(20), 90),
                    (ticks::ms(150), 9),
                    (ticks::ms(800), 1),
                ]);
                (r.random_range(100_000..350_000), r.random_range(60..250), j)
            } else {
                let j = Jitter::Exp {
                    mean: ticks::ms(5),
                    cap: ticks::ms(50),
                };
                if i < self.slow + self.mid {
                    (
                        r.random_range(400_000..1_000_000),
                        r.random_range(40..150),
                        j,
                    )
                } else {
                    (
                        r.random_range(1_200_000..2_000_000),
                        r.random_range(30..100),
                        j,
                    )
                }
            };
            let mut p = PeerSpec::seeder(rate, ticks::ms(rtt))
                .jitter(jitter)
                .join_at(ticks::ms(r.random_range(0..1500)));
            if i < self.slow && i % 3 == 2 {
                p = p.holdings(Holdings::Fraction(r.random_range(0.5..0.95)));
            }
            s = s.peer(p);
        }
        let seeks = (0..16)
            .map(|_| (r.random_range(0..file - 4 * MIB) & !0xFFFF, 4 * MIB))
            .collect();
        s.seek_unit = 4 * MIB;
        s.net.downlink = Some(self.downlink);
        if self.tv {
            s = s.sched_config(seedpipe_sched::SchedConfig::tv());
            s.hash.pool_threads = 1;
        }
        s.player(
            PlaySpec::download()
                .range(16 * MIB, closed)
                .chain(seeks, ticks::ms(50)),
        )
        .at(
            ticks::secs(2),
            Action::Open {
                player: 0,
                file: 0,
                off: 0,
            },
        )
        .duration(ticks::secs(150))
    }
}

/// `sim_seek_tv`: the RT-G2 seek bench. 40 peers (32 at 0.1-0.35 MB/s, 6 at
/// 0.4-1, 2 at 1.2-2) behind a 12 MiB/s link (2.4 GHz Wi-Fi), TV profile,
/// 64 MiB, one hash thread. `closed`: the ranges are closed and the
/// scheduler is told their end (`ReaderOpen::end`); else they look like
/// open ranges the client abandons after 4 MiB.
pub fn seek_tv(seed: u64, closed: bool) -> Scenario {
    SeekMix {
        name: "sim_seek_tv",
        slow: 32,
        mid: 6,
        fast: 2,
        downlink: 12 * MIB,
        tv: true,
    }
    .build(seed, closed)
}

/// `sim_seek_desktop`: the same bench on the desktop profile: 80 peers (66
/// slow, 10 moderate, 4 fast) behind a 40 MB/s link, 64 MiB.
pub fn seek_desktop(seed: u64, closed: bool) -> Scenario {
    SeekMix {
        name: "sim_seek_desktop",
        slow: 66,
        mid: 10,
        fast: 4,
        downlink: 40_000_000,
        tv: false,
    }
    .build(seed, closed)
}

/// `s` behind a bufferbloated downlink, as the RT-G2 sees on 2.4 GHz Wi-Fi:
/// the access point's buffer holds `WIFI_LINK_QUEUE` of data before the
/// senders back off, and each remote peer has `WIFI_SEND_BUFFER` of its rate
/// committed to its socket, past the reach of a Cancel. Readahead requested
/// before a seek then still arrives ahead of the seek's head, which is what
/// makes open-range seeks on the box 1.65x slower than closed ones (the plain
/// model gives 1.2x). Only changes a scenario with a downlink
/// (`NetConfig::downlink`).
pub fn wifi_downlink(mut s: Scenario) -> Scenario {
    if s.net.downlink.is_some() {
        s.net.link_queue = WIFI_LINK_QUEUE;
        s.net.send_buffer = WIFI_SEND_BUFFER;
    }
    s
}

/// Bottleneck queue of the Wi-Fi downlink model (`wifi_downlink`).
pub const WIFI_LINK_QUEUE: Tick = ticks::ms(300);
/// Uncancellable send buffer per remote peer (`wifi_downlink`).
pub const WIFI_SEND_BUFFER: Tick = ticks::ms(500);

/// `s` with every seek after the first range reading 32 MiB instead of the
/// bench's 4 MiB: a player filling its buffer after a seek. What the
/// read-ahead gate (`SchedConfig::seek_ra_gate`) costs once the head is in
/// shows in how long the chain takes.
pub fn long_reads(mut s: Scenario) -> Scenario {
    for p in &mut s.players {
        for c in &mut p.chain {
            c.1 = 32 * MIB;
        }
    }
    s
}

/// `sim_chunked_tv`: the `seek_tv` swarm read by a 1.5 MB/s player that asks
/// for the file in back-to-back closed `chunk`-byte ranges from the start
/// (as Safari/AVPlayer and some DLNA renderers do), 20 ms between requests,
/// each end announced. Only the first range is a fresh start; the rest carry
/// the stream on and must keep its readahead.
pub fn chunked_tv(seed: u64, chunk: u64) -> Scenario {
    const RATE: u64 = 1_500_000;
    let mut s = seek_tv(seed, true);
    s.name = "sim_chunked_tv".into();
    let n = RATE * 150 / chunk + 2;
    let chain = (1..n).map(|k| (k * chunk, chunk)).collect();
    s.players[0] = PlaySpec::player(RATE)
        .range(chunk, true)
        .chain(chain, ticks::ms(20));
    s
}

/// Bytes a cold start or a seek reads in `cold_start_tv` (a player's first
/// buffer of a 4K remux).
pub const COLD_START_READ: u64 = 24 * MIB;

/// `sim_cold_start_tv`: the first 24 MiB of a 4K remux on the TV profile right
/// after its metadata arrived, as measured on the RT-G2 (4 MiB pieces, 64 MiB,
/// one hash thread, 2.4 GHz Wi-Fi at about 12 MiB/s). Five peers come over
/// from the metadata lookup; the rest connect over the next 8 s and unchoke
/// 0.2-0.9 s later. Of 30, two give 3-5 MB/s, two 1-1.5 MB/s, four 0.3-0.6 MB/s
/// and the rest 30-200 kB/s, so a block that lands on a slow peer before any
/// rate is known holds its whole piece back. Then, 2 s after each read is in,
/// the same read at 40%, 70%, 15% and 55% of the file (four seeks; the last
/// peers may still be connecting during the first). All are closed ranges, as
/// the bench's curl sends them.
pub fn cold_start_tv(seed: u64) -> Scenario {
    let file = 16 * GIB;
    let mut r = rng(seed, 53);
    let mut s = Scenario::new("sim_cold_start_tv", seed, 4 * MIB as u32, &[file]).cap(64 * MIB);
    let n = 30u64;
    // Which peers are the fast ones is the luck of the draw, as on the box.
    let mut order: Vec<u64> = (0..n).collect();
    for i in (1..order.len()).rev() {
        order.swap(i, r.random_range(0..=i));
    }
    for (i, class) in order.into_iter().enumerate() {
        let (rate, rtt) = match class {
            0..=1 => (
                r.random_range(3_000_000..5_000_000),
                r.random_range(30..120),
            ),
            2..=3 => (
                r.random_range(1_000_000..1_500_000),
                r.random_range(40..150),
            ),
            4..=7 => (r.random_range(300_000..600_000), r.random_range(60..250)),
            _ => (r.random_range(30_000..200_000), r.random_range(60..700)),
        };
        // As in the seek bench: a connection's messages keep their order, so
        // the long-tailed histogram is for the slow peers only.
        let jitter = if class < 8 {
            Jitter::Exp {
                mean: ticks::ms(5),
                cap: ticks::ms(50),
            }
        } else {
            Jitter::Histogram(vec![
                (ticks::ms(20), 90),
                (ticks::ms(150), 9),
                (ticks::ms(800), 1),
            ])
        };
        let join = if i < 5 {
            0
        } else {
            ticks::ms(r.random_range(300..8000))
        };
        s = s.peer(
            PeerSpec::seeder(rate, ticks::ms(rtt))
                .jitter(jitter)
                .join_at(join)
                .choke_policy(ChokePolicy {
                    unchoke_delay: ticks::ms(r.random_range(200..900)),
                    ..ChokePolicy::default()
                }),
        );
    }
    s.seek_unit = COLD_START_READ;
    s.net.downlink = Some(12 * MIB);
    s.hash.pool_threads = 1;
    let seeks = [40, 70, 15, 55]
        .iter()
        .map(|pct| ((file / 100 * pct) & !0xFFFF, COLD_START_READ))
        .collect();
    wifi_downlink(s)
        .sched_config(seedpipe_sched::SchedConfig::tv())
        .player(
            PlaySpec::download()
                .range(COLD_START_READ, true)
                .chain(seeks, ticks::secs(2)),
        )
        .at(
            ticks::ms(200),
            Action::Open {
                player: 0,
                file: 0,
                off: 0,
            },
        )
        .duration(ticks::secs(90))
}
