//! Scenario tests from DESIGN §13.3, run against the real scheduler.
//!
//! Each test separates correctness checks (always fatal) from DESIGN targets
//! (marked `TARGET`; fatal unless `SEEDPIPE_SIM_TARGETS=warn`). Reports are printed
//! to stderr (`--nocapture` to see them). Golden values live in `tests/golden/`;
//! `SEEDPIPE_SIM_BLESS=1` records them, `SEEDPIPE_SIM_SEED=n` runs another seed
//! (golden checks then skipped), `SEEDPIPE_SIM_JSON_DIR=dir` writes JSON reports.

use std::path::PathBuf;

use seedpipe_testkit::check::{apply_env, dump_json, scenario_seed, seek_fixes_off_by_env};
use seedpipe_testkit::{
    Action, Checks, LatencyStats, MIB, PeerReport, PlaySpec, Scenario, SimReport, run, scenarios,
};
use seedpipe_types::{Tick, ticks};

fn golden(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("golden")
        .join(format!("{name}.json"))
}

fn ms(t: Tick) -> f64 {
    t as f64 / 1000.0
}

fn show(rep: &SimReport) {
    eprintln!("{}", rep.summary());
    dump_json(rep);
}

/// Checks every scenario shares.
fn common(c: &mut Checks, rep: &SimReport, expect_no_fail: bool) {
    c.clean(rep);
    if expect_no_fail {
        c.require(
            rep.fails.is_empty(),
            format!(
                "{} Fail command(s) although every piece has healthy holders",
                rep.fails.len()
            ),
        );
    }
}

#[test]
fn sim_seek_storm() {
    let (seed, use_golden) = scenario_seed();
    let rep = run(&apply_env(scenarios::seek_storm(seed)));
    show(&rep);
    let mut c = Checks::new("sim_seek_storm");
    common(&mut c, &rep, true);
    let s = rep.seek_stats();
    c.require(
        rep.seek_count() >= 20,
        format!("only {} seeks issued", rep.seek_count()),
    );
    c.target(
        s.count >= 20,
        format!(
            "TARGET: {} of {} seeks completed before the next one (want >= 20)",
            s.count,
            rep.seek_count()
        ),
    );
    c.target(
        rep.incomplete_seeks(false) == 0,
        format!(
            "TARGET: {} seek(s) never completed",
            rep.incomplete_seeks(false)
        ),
    );
    // Two absent pieces require 4 MiB over a 40 MB/s swarm plus 50 ms RTT.
    for (two_cold, limit_ms) in [(false, 150), (true, 200)] {
        let group = if two_cold {
            "two cold pieces"
        } else {
            "other seeks"
        };
        let stats = LatencyStats::from_samples(
            rep.seeks
                .iter()
                .filter(|sample| !sample.initial && (sample.cold_pieces == 2) == two_cold)
                .filter_map(|sample| sample.latency)
                .collect(),
        );
        if use_golden {
            c.require(stats.count > 0, format!("no completed samples for {group}"));
        }
        if stats.count > 0 {
            c.note(format!(
                "{group}: p50 {:.0} ms over {} seeks",
                ms(stats.p50),
                stats.count
            ));
            c.target(
                stats.p50 <= ticks::ms(limit_ms),
                format!(
                    "TARGET: {group} p50 {:.0} ms > {limit_ms} ms",
                    ms(stats.p50)
                ),
            );
        }
    }
    c.target(
        s.p90 <= ticks::ms(250),
        format!("TARGET: seek p90 {:.0} ms > 250 ms", ms(s.p90)),
    );
    // TARGET (§12 Waste): duplicates <= 5% in the seek storm.
    c.target(
        rep.dup_pct() <= 5.0,
        format!("TARGET: dup {:.2}% > 5% in the seek storm", rep.dup_pct()),
    );
    if use_golden {
        c.golden(&golden("sim_seek_storm"), &rep.golden_metrics(), 0.10);
    }
    c.finish();
}

#[test]
fn sim_dup_pct() {
    let (seed, use_golden) = scenario_seed();
    let rep = run(&apply_env(scenarios::dup_mixed(seed)));
    show(&rep);
    let mut c = Checks::new("sim_dup_pct");
    common(&mut c, &rep, true);
    // TARGET (§12 Waste): duplicates <= 3% of all bytes, cancelled-but-arrived <= 2%.
    c.target(
        rep.dup_pct() <= 3.0,
        format!("TARGET: dup {:.2}% > 3%", rep.dup_pct()),
    );
    c.target(
        rep.cancelled_arrived_pct() <= 2.0,
        format!(
            "TARGET: cancelled-but-arrived {:.2}% > 2%",
            rep.cancelled_arrived_pct()
        ),
    );
    c.target(
        rep.incomplete_seeks(false) == 0,
        format!(
            "TARGET: {} seek(s) never completed",
            rep.incomplete_seeks(false)
        ),
    );
    if use_golden {
        c.golden(&golden("sim_dup_pct"), &rep.golden_metrics(), 0.10);
    }
    c.finish();
}

#[test]
fn sim_large_pieces_small_cap() {
    let (seed, use_golden) = scenario_seed();
    let scn = apply_env(scenarios::large_pieces_small_cap(seed));
    let rep = run(&scn);
    show(&rep);
    let mut c = Checks::new("sim_large_pieces_small_cap");
    // `clean` includes the cap: payload <= 32 MiB, plus one 16 MiB piece for Critical.
    common(&mut c, &rep, true);
    // Progress: the 2 MB/s player must get most of its bytes (it plays ~60 s).
    let mib = rep.bytes.read_by_players / (1024 * 1024);
    c.target(mib >= 64, format!("TARGET: player read only {mib} MiB"));
    c.target(
        rep.incomplete_seeks(false) == 0,
        format!(
            "TARGET: {} seek(s) never completed",
            rep.incomplete_seeks(false)
        ),
    );
    // A closed reader that lingers must not starve the next one (regression: it
    // held its window and a seek waited out the 3 s linger).
    c.target(
        rep.readers.stalls == 0,
        format!("TARGET: {} stall(s) with 16 MiB pieces", rep.readers.stalls),
    );
    // TARGET (§12): 16 MiB-piece torrent seek p50 <= 0.8 s.
    let s = rep.seek_stats();
    c.target(
        s.p50 <= ticks::ms(800),
        format!(
            "TARGET: seek p50 {:.0} ms > 800 ms with 16 MiB pieces",
            ms(s.p50)
        ),
    );
    c.note(format!(
        "peak reservation {} MiB of a {} MiB cap",
        rep.peak_held_bytes() >> 20,
        rep.cap_bytes() >> 20
    ));
    if use_golden {
        c.golden(
            &golden("sim_large_pieces_small_cap"),
            &rep.golden_metrics(),
            0.10,
        );
    }
    c.finish();
}

/// Four readers each open a 16 MiB piece with room for two: the pieces are
/// finished in the order of the waits, so nobody waits long and the cap is
/// enough. (All four at once took the emergency space as well, and the median
/// start was 1.4 s instead of 0.9 s.)
#[test]
fn sim_parallel_large_pieces_small_cap() {
    const PIECE_BYTES: u64 = 16 * 1024 * 1024;
    let (seed, _) = scenario_seed();
    let mut scn = scenarios::reference_seeders(
        Scenario::new(
            "sim_parallel_large_pieces_small_cap",
            seed,
            PIECE_BYTES as u32,
            &[PIECE_BYTES; 4],
        )
        .cap(2 * PIECE_BYTES)
        .duration(ticks::secs(16)),
        8,
    );
    for player in 0..4 {
        scn = scn.player(PlaySpec::download()).at(
            ticks::secs(1) + ticks::ms(10 * u64::from(player)),
            Action::Open {
                player,
                file: player,
                off: 0,
            },
        );
    }
    let rep = run(&apply_env(scn));
    show(&rep);
    let mut c = Checks::new("sim_parallel_large_pieces_small_cap");
    common(&mut c, &rep, true);
    c.require(
        rep.readers.max_wait <= ticks::secs(2),
        format!(
            "a reader waited {:.3} s > 2 s",
            rep.readers.max_wait as f64 / 1e6
        ),
    );
    c.require(
        rep.peak_held_bytes() <= rep.cap_bytes(),
        format!(
            "held {} MiB > the {} MiB cap",
            rep.peak_held_bytes() >> 20,
            rep.cap_bytes() >> 20
        ),
    );
    c.require(
        rep.bytes.read_by_players == 4 * PIECE_BYTES,
        format!(
            "read {} of {} bytes",
            rep.bytes.read_by_players,
            4 * PIECE_BYTES
        ),
    );
    c.finish();
}

#[test]
fn sim_fifo_peers_ignore_cancel() {
    let (seed, use_golden) = scenario_seed();
    let rep = run(&apply_env(scenarios::fifo_ignore_cancel(seed)));
    show(&rep);
    let mut c = Checks::new("sim_fifo_peers_ignore_cancel");
    common(&mut c, &rep, true);
    // TARGET (§13.3): waste (dup + stale + abandoned) <= 5% of all bytes downloaded.
    c.target(
        rep.waste_pct() <= 5.0,
        format!("TARGET: waste {:.2}% > 5%", rep.waste_pct()),
    );
    c.target(
        rep.incomplete_seeks(false) == 0,
        format!(
            "TARGET: {} seek(s) never completed",
            rep.incomplete_seeks(false)
        ),
    );
    c.note(format!(
        "cancelled-but-arrived {:.2}%, seek p50 {:.0} ms",
        rep.cancelled_arrived_pct(),
        ms(rep.seek_stats().p50)
    ));
    if use_golden {
        c.golden(
            &golden("sim_fifo_peers_ignore_cancel"),
            &rep.golden_metrics(),
            0.10,
        );
    }
    c.finish();
}

/// The hole readers: a Fail for the reader that seeked into the hole within
/// stall_timeout + 1 s, and none for the reader in the healthy region.
fn hole_checks(name: &str, scn: &seedpipe_testkit::Scenario) {
    let rep = run(scn);
    show(&rep);
    let mut c = Checks::new(name);
    c.clean(&rep);
    let hole = rep
        .seeks
        .iter()
        .find(|s| !s.initial && s.opened_at == scenarios::HOLE_SEEK_AT);
    c.require(hole.is_some(), "the seek into the hole was not issued");
    let Some(hole) = hole else {
        c.finish();
        return;
    };
    let bound = scn.stall_timeout() + ticks::secs(1);
    let fail = rep.fails.iter().find(|f| f.reader == hole.reader);
    // TARGET (§10, §13.3): Fail within stall_timeout + 1 s of the reader's wait.
    match fail {
        Some(f) => {
            let after = f.at - hole.opened_at;
            c.target(
                after <= bound,
                format!(
                    "TARGET: Fail after {:.2} s > stall_timeout + 1 s = {:.2} s",
                    ms(after) / 1e3,
                    ms(bound) / 1e3
                ),
            );
            c.note(format!(
                "Fail {:?} {:.2} s after the seek",
                f.err,
                ms(after) / 1e3
            ));
        }
        None => c.target(
            false,
            format!(
                "TARGET: no Fail for the reader stuck in the hole within {:.1} s",
                ms(rep.sim_end - hole.opened_at) / 1e3
            ),
        ),
    }
    let others = rep.fails.iter().filter(|f| f.reader != hole.reader).count();
    c.target(
        others == 0,
        format!("TARGET: {others} Fail(s) for readers that had holders"),
    );
    // TARGET (§10 ladder): discovery is poked after 3 s of waiting.
    c.target(
        rep.commands.discovers > 0,
        "TARGET: no Discover while a reader waited with no holders",
    );
    c.finish();
}

#[test]
fn sim_zero_holders_fails_in_bound() {
    let (seed, _) = scenario_seed();
    hole_checks(
        "sim_zero_holders_fails_in_bound",
        &apply_env(scenarios::zero_holders(seed)),
    );
}

#[test]
fn sim_dead_holder_fails_in_bound() {
    let (seed, _) = scenario_seed();
    hole_checks(
        "sim_dead_holder_fails_in_bound",
        &apply_env(scenarios::dead_holder(seed)),
    );
}

/// A flat-out download on a real-swarm mix (one 25 MB/s peer, one 7 MB/s, many slow
/// ones with long RTTs), 256 KiB pieces, 64 MiB cap. Regression guard for the M3
/// fixes: deadlines at the real consumption rate, a deadline-aware slow rule, depth
/// from the windowed-max bandwidth, and in-flight cancels not counted as ignored.
#[test]
fn sim_seq_download() {
    let (seed, _) = scenario_seed();
    let mut scn = apply_env(scenarios::seq_download_small_pieces(seed));
    // 300k events: check invariants every 32nd to keep the suite fast.
    scn.limits.check_every = scn.limits.check_every.max(32);
    let secs = ticks::as_secs_f64(scn.duration);
    let rep = run(&scn);
    show(&rep);
    let mut c = Checks::new("sim_seq_download");
    common(&mut c, &rep, true);
    let mbs = rep.bytes.read_by_players as f64 / 1e6 / secs;
    c.note(format!("download {mbs:.1} MB/s of ~38 MB/s offered"));
    // Before the fixes this swarm gave about 6 MB/s; now 22-24 MB/s.
    c.target(
        mbs >= 15.0,
        format!("TARGET: download {mbs:.1} MB/s < 15 MB/s"),
    );
    c.finish();
}

/// Runs a fast-seeder scenario with invariants checked every 32nd event (they
/// are long) and the shared checks: clean, no Fail, and the golden values.
fn hol_run(name: &str, scn: Scenario) -> (SimReport, Checks) {
    let (_, use_golden) = scenario_seed();
    let mut scn = apply_env(scn);
    scn.limits.check_every = scn.limits.check_every.max(32);
    let rep = run(&scn);
    show(&rep);
    let mut c = Checks::new(name);
    common(&mut c, &rep, true);
    let offered = rep.fast_offered() as f64 / 1e6;
    for p in rep.fast_set() {
        c.note(format!(
            "fast peer {} ({:.1} MB/s) connected {:.1} s, {:.0}% used",
            p.slot.0,
            p.rate as f64 / 1e6,
            ticks::as_secs_f64(p.connected_time),
            p.utilisation() * 100.0
        ));
    }
    c.note(format!(
        "read {:.1} MB/s of {offered:.1} MB/s offered by the fast set; head wait p90 {:.0} ms; peak partials {}; peak verified ahead {:.1} MiB",
        rep.bytes.read_by_players as f64 / 1e6 / ticks::as_secs_f64(rep.sim_end),
        ms(rep.head_wait_stats(0).p90),
        rep.memory.peak_partials,
        rep.peak_verified_ahead_mib()
    ));
    if use_golden {
        let mut metrics = rep.golden_metrics();
        metrics.extend(rep.throughput_metrics());
        c.golden(&golden(name), &metrics, 0.10);
    }
    (rep, c)
}

/// Read rate over `[from, to)` seconds must reach `share` of the fast set's rate.
fn read_share(c: &mut Checks, rep: &SimReport, from: u64, to: u64, share: f64) {
    let got = rep.read_rate(ticks::secs(from), ticks::secs(to)) / 1e6;
    let want = rep.fast_offered() as f64 / 1e6 * share;
    c.target(
        got >= want,
        format!(
            "TARGET: read {got:.1} MB/s over t={from}..{to} s < {want:.1} MB/s ({:.0}% of the fast set)",
            share * 100.0
        ),
    );
}

/// Fast seeders connected by `by` seconds (and never disconnected since).
fn fast_by(rep: &SimReport, by: u64) -> Vec<&PeerReport> {
    rep.fast_set()
        .filter(|p| p.last_join.is_some_and(|t| t <= ticks::secs(by)))
        .collect()
}

/// At least `n` fast seeders connected by `by` seconds; none ever dropped, and
/// each one connected used for at least 80% of its rate while connected.
fn fast_joined(c: &mut Checks, rep: &SimReport, n: usize, by: u64) {
    let joined = fast_by(rep, by).len();
    c.target(
        joined >= n,
        format!("TARGET: {joined} fast peers connected by {by} s (want >= {n})"),
    );
    for p in rep.fast_set().filter(|p| p.last_join.is_some()) {
        c.target(
            p.disconnected.is_none(),
            format!(
                "TARGET: fast peer {} was disconnected ({:?})",
                p.slot.0, p.disconnected
            ),
        );
        c.target(
            p.utilisation() >= 0.8,
            format!(
                "TARGET: fast peer {} used {:.0}% < 80% while connected",
                p.slot.0,
                p.utilisation() * 100.0
            ),
        );
    }
}

/// Read rate over `[from, to)` seconds must reach `share` of the rate of the
/// fast seeders connected by `from`.
fn read_share_connected(c: &mut Checks, rep: &SimReport, from: u64, to: u64, share: f64) {
    let got = rep.read_rate(ticks::secs(from), ticks::secs(to)) / 1e6;
    let fast: u64 = fast_by(rep, from).iter().map(|p| p.rate).sum();
    let want = fast as f64 / 1e6 * share;
    c.target(
        got >= want,
        format!(
            "TARGET: read {got:.1} MB/s over t={from}..{to} s < {want:.1} MB/s ({:.0}% of the fast seeders connected by {from} s)",
            share * 100.0
        ),
    );
}

/// Turnover settles: fewer than a quarter as many slow drops in the last 30 s
/// as in the first 30 s after probation.
fn turnover_settles(c: &mut Checks, rep: &SimReport, scn: &Scenario) {
    let count = |from: Tick| {
        let to = from + ticks::secs(30);
        rep.slow_drop_times
            .iter()
            .filter(|&&t| t >= from && t < to)
            .count()
    };
    let first = count(scn.sched.turnover_probation);
    let last = count(scn.duration.saturating_sub(ticks::secs(30)));
    c.note(format!(
        "slow drops: {first} in the first 30 s after probation, {last} in the last 30 s"
    ));
    c.target(
        last * 4 <= first.max(4),
        format!("TARGET: turnover does not settle: {first} slow drops early, {last} late"),
    );
}

/// Connected peers never exceed the cap plus the replacement dials.
fn within_peer_cap(c: &mut Checks, rep: &SimReport, scn: &Scenario) {
    let limit = scn.peer_cap.map_or(usize::MAX, |n| n + scn.replace_dials);
    c.require(
        rep.peak_connected() as usize <= limit,
        format!("{} peers connected > {limit}", rep.peak_connected()),
    );
}

/// The mean use of the fast seeders over their connected time.
fn fast_use(rep: &SimReport) -> f64 {
    let fast: Vec<f64> = rep.fast_set().map(PeerReport::utilisation).collect();
    fast.iter().sum::<f64>() / fast.len().max(1) as f64
}

/// 116 slow peers hold the head while 4 fast seeders (connected last) idle: the
/// fill must keep slow peers off the head and rescue head blocks they hold.
/// Fast-seeder use varies by seed (fast seeders that join after slow peers
/// took the readahead start unsampled), so it is gated over five seeds.
#[test]
fn sim_hol_connected() {
    let (seed, _) = scenario_seed();
    let (rep, mut c) = hol_run("sim_hol_connected", scenarios::hol_connected(seed));
    read_share(&mut c, &rep, 10, 30, 0.7);
    let late = rep.head_wait_stats(ticks::secs(10));
    c.target(
        late.max <= ticks::ms(1500),
        format!(
            "TARGET: reader waited {:.0} ms after t=10 s (want <= 1500 ms)",
            ms(late.max)
        ),
    );
    // From t=10 s: in the first second 116 unsampled peers each start a piece,
    // before any rate sample lets the slow rule tell them apart. The seek
    // switches (§8 "Seeks on slow swarms") raised the mean over seeds 1-9 from
    // 61 to 71 (seed 1: 50 -> 75; single seeds range 47-112 either way) while
    // the read rose 4% and the head wait p90 fell from 98 to 68 ms.
    let partials = rep.peak_partials_from(ticks::secs(10));
    c.note(format!("peak partials after t=10 s: {partials}"));
    c.target(
        partials < 80,
        format!("TARGET: {partials} partial pieces at peak after t=10 s (want < 80)"),
    );
    c.target(
        rep.dup_pct() <= 5.0,
        format!("TARGET: dup {:.2}% > 5%", rep.dup_pct()),
    );
    let others: Vec<u64> = (1..=5).filter(|&s| s != seed).take(4).collect();
    let mut uses: Vec<f64> = std::thread::scope(|s| {
        let runs: Vec<_> = others
            .iter()
            .map(|&seed| {
                s.spawn(move || {
                    let mut scn = apply_env(scenarios::hol_connected(seed));
                    scn.limits.check_every = scn.limits.check_every.max(32);
                    let rep = run(&scn);
                    assert!(
                        rep.violations.is_empty(),
                        "seed {seed}: {:?}",
                        rep.violations
                    );
                    fast_use(&rep)
                })
            })
            .collect();
        runs.into_iter()
            .map(|r| r.join().expect("seed run"))
            .collect()
    });
    uses.insert(0, fast_use(&rep));
    let mean = uses.iter().sum::<f64>() / uses.len() as f64;
    c.note(format!(
        "fast seeders used {uses:.2?} over seeds {seed}, {others:?} (mean {mean:.2})"
    ));
    c.target(
        uses.iter().all(|&u| u >= 0.65) && mean >= 0.7,
        format!("TARGET: fast seeders used {uses:.2?} (want each >= 65%, mean >= 70%)"),
    );
    c.finish();
}

/// The desktop profile at its 80-peer target, all slow; a realistic book of
/// 124 more (seeders claimed by PEX, a quarter of the rest stale) holds 4 fast
/// seeders anywhere. Turnover must find most of them, use them, and settle.
#[test]
fn sim_hol_desktop() {
    let (seed, _) = scenario_seed();
    let scn = scenarios::hol_desktop(seed);
    let (rep, mut c) = hol_run("sim_hol_desktop", scn.clone());
    within_peer_cap(&mut c, &rep, &scn);
    fast_joined(&mut c, &rep, 3, 90);
    read_share_connected(&mut c, &rep, 90, 150, 0.6);
    turnover_settles(&mut c, &rep, &scn);
    c.finish();
}

/// The TV profile (40 peers, 32 MiB, one hash thread), all slow; a realistic
/// book of 63 more holds 3 fast 3-5 MB/s seeders. At the TV's slower pace
/// turnover must find one and use it, and the read must not sag like the
/// 1.2 MiB/s box stall.
#[test]
fn sim_hol_tv() {
    let (seed, _) = scenario_seed();
    let scn = scenarios::hol_tv(seed);
    let (rep, mut c) = hol_run("sim_hol_tv", scn.clone());
    within_peer_cap(&mut c, &rep, &scn);
    fast_joined(&mut c, &rep, 1, 100);
    read_share_connected(&mut c, &rep, 100, 120, 0.5);
    let end = scn.duration / ticks::secs(1);
    let worst = (75..=end.saturating_sub(5))
        .map(|from| {
            let mbs = rep.read_rate(ticks::secs(from), ticks::secs(from + 5)) / 1e6;
            (mbs, from)
        })
        .min_by(|a, b| a.0.total_cmp(&b.0));
    if let Some((mbs, from)) = worst {
        c.target(
            mbs >= 1.5,
            format!(
                "TARGET: read {mbs:.2} MB/s over t={from}..{} s < 1.5 MB/s",
                from + 5
            ),
        );
    }
    c.finish();
}

/// A uniformly slow capped swarm: turnover may churn slow for slow, but must cost
/// at most 5% of the throughput and no extra waiting.
#[test]
fn sim_uniform_slow_capped() {
    let (seed, _) = scenario_seed();
    let scn = scenarios::uniform_slow_capped(seed);
    let (rep, mut c) = hol_run("sim_uniform_slow_capped", scn.clone());
    within_peer_cap(&mut c, &rep, &scn);
    let mut off = scenarios::without_turnover(scn);
    off.limits.check_every = off.limits.check_every.max(32);
    let base = run(&off);
    let (got, want) = (rep.bytes.read_by_players, base.bytes.read_by_players);
    c.target(
        got as f64 >= want as f64 * 0.95,
        format!("TARGET: read {got} bytes < 95% of {want} without turnover"),
    );
    let total_wait = |r: &SimReport| r.readers.waits.iter().map(|w| w.1).sum::<Tick>();
    let (wait, base_wait) = (total_wait(&rep), total_wait(&base));
    c.target(
        wait as f64 <= base_wait as f64 * 1.1 + 500_000.0,
        format!(
            "TARGET: reader waited {:.0} ms in all vs {:.0} ms without turnover",
            ms(wait),
            ms(base_wait)
        ),
    );
    c.finish();
}

/// A 55 Mbit/s player on the TV profile in a long-tailed swarm with 4 MiB
/// pieces (a field report: 40 peers, a steady 40 Mbit/s). The slow rule must
/// judge a peer by its share of a piece, not the whole piece, or most
/// connected peers get no readahead; turnover must replace the peers that
/// still get none, though they show no saturated rate, and rest once the
/// player keeps up. Against the same run with all of that off (`slow_share`,
/// the idle pace, the ahead test, and the later `unproven_ratio` and
/// `slow_start_drain`: the 1.1.0 scheduler, which read 25-47
/// Mbit/s over the last 300 s on seeds 1-6) it must reach the bitrate.
#[test]
fn sim_long_tail_tv() {
    let (seed, _) = scenario_seed();
    let scn = scenarios::long_tail_tv(seed);
    let (rep, mut c) = hol_run("sim_long_tail_tv", scn.clone());
    within_peer_cap(&mut c, &rep, &scn);
    let mbit =
        |r: &SimReport, from: u64, to: u64| r.read_rate(ticks::secs(from), ticks::secs(to)) * 8e-6;
    let need = scenarios::LONG_TAIL_BITRATE as f64 * 8e-6;
    let end = scn.duration / ticks::secs(1);
    let mut old = scn.clone();
    old.sched.slow_share_bytes = 0;
    old.sched.turnover_idle_every = old.sched.turnover_every;
    old.sched.turnover_ahead_secs = 0.0;
    old.sched.unproven_ratio = 0.0;
    old.sched.slow_start_drain = 0.0;
    old.limits.check_every = old.limits.check_every.max(32);
    let base = run(&apply_env(old));
    let stalled = |r: &SimReport| ticks::as_secs_f64(r.readers.stall_time);
    c.note(format!(
        "read {:.1} Mbit/s over the run, {:.1} over the last 300 s ({:.1} and {:.1} as in 1.1.0); stalled {:.0} s ({:.0} s); {} slow drops ({})",
        mbit(&rep, 0, end),
        mbit(&rep, end - 300, end),
        mbit(&base, 0, end),
        mbit(&base, end - 300, end),
        stalled(&rep),
        stalled(&base),
        rep.slow_drop_times.len(),
        base.slow_drop_times.len(),
    ));
    let late = mbit(&rep, end - 300, end);
    c.target(
        late >= need * 0.98,
        format!("TARGET: read {late:.1} Mbit/s over the last 300 s < 98% of {need:.1}"),
    );
    let all = mbit(&rep, 0, end);
    c.target(
        all >= need * 0.9,
        format!("TARGET: read {all:.1} Mbit/s over the run < 90% of {need:.1}"),
    );
    let (got, was) = (rep.bytes.read_by_players, base.bytes.read_by_players);
    c.target(
        got as f64 >= was as f64 * 1.1,
        format!("TARGET: read {got} bytes < 110% of {was} as in 1.1.0"),
    );
    c.target(
        stalled(&rep) <= 60.0,
        format!(
            "TARGET: the player stalled {:.0} s (want <= 60)",
            stalled(&rep)
        ),
    );
    // Once the player keeps up, turnover rests.
    let last = rep
        .slow_drop_times
        .iter()
        .filter(|&&t| t >= scn.duration - ticks::secs(120))
        .count();
    c.target(
        last <= 6,
        format!("TARGET: {last} slow drops in the last 120 s of a player that keeps up"),
    );
    c.finish();
}

/// With every fast-seeder behaviour switched off (`scenarios::legacy`), the
/// scheduler makes exactly the 0.7.0 decisions: the full JSON report of three
/// rate-mixed runs (heterogeneous peers, seeks, a flat-out download) matches,
/// byte for byte, the report the 0.7.0 scheduler gave (`tests/legacy_0_7_0/`,
/// recorded with `sim_run <scenario> <seed> 1 --json` on 0.7.0, less the later
/// "throughput" key). If the report format or the simulator changes, record them
/// again from a 0.7.0 checkout with the new code (done for `random_mix_7` when the
/// simulator began to match blocks to requests as the engine does).
#[test]
fn legacy_switches_reproduce_0_7_0() {
    type Make = fn(u64) -> Scenario;
    let cases: [(&str, Make, u64); 3] = [
        ("dup_mixed", scenarios::dup_mixed, 1),
        ("random_mix_7", scenarios::random_mix, 7),
        ("seq_download", scenarios::seq_download_small_pieces, 1),
    ];
    for (name, make, seed) in cases {
        let mut scn = scenarios::legacy(make(seed));
        // Checking invariants less often changes nothing the scheduler does.
        scn.limits.check_every = 32;
        let json = run(&scn).to_json();
        let json = match json.find(",\"throughput\":") {
            Some(i) => format!("{}}}", &json[..i]),
            None => json,
        };
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("legacy_0_7_0")
            .join(format!("{name}.json"));
        let want = std::fs::read_to_string(&path).expect("0.7.0 report");
        assert_eq!(json, want.trim_end(), "{name} differs from 0.7.0");
    }
}

/// Cache burst (DESIGN §6.4), desktop: `hol_desktop` at 64 MiB bursting to
/// 256 MiB reads at least 5% more in its first 45 s, summed over 12 seeds,
/// than at a fixed 64 MiB (+7.2% measured), and every run stays clean: no
/// reservation above the cap in effect, the cap never lowered below what is
/// held.
#[test]
fn sim_hol_desktop_burst() {
    let (seed, _) = scenario_seed();
    let mut c = Checks::new("sim_hol_desktop_burst");
    let (mut base, mut burst) = (0u64, 0u64);
    for s in seed..seed + 12 {
        let mut scn = apply_env(scenarios::hol_desktop(s)).duration(ticks::secs(45));
        scn.limits.check_every = 5000;
        let fixed = run(&scn);
        let grown = run(&scn.clone().burst(256 << 20));
        c.clean(&fixed);
        c.clean(&grown);
        c.require(
            grown.memory.peak_cap_slabs == 4096,
            format!("seed {s}: peak cap {} slabs", grown.memory.peak_cap_slabs),
        );
        c.note(format!(
            "seed {s}: read {} MB at 64 MiB, {} MB bursting to 256 MiB",
            fixed.bytes.read_by_players / 1_000_000,
            grown.bytes.read_by_players / 1_000_000
        ));
        base += fixed.bytes.read_by_players;
        burst += grown.bytes.read_by_players;
    }
    let gain = burst as f64 / base as f64 - 1.0;
    c.note(format!("burst reads {:+.1}% in all", gain * 100.0));
    // +25% with the seek switches off. They lift the fixed 64 MiB runs by 12%
    // (8.83 -> 9.87 GB over the 12 seeds) and the bursting ones by 2%, so the
    // burst's margin is smaller, not its read. `slow_start_drain` did the
    // same again: 9.54 -> 10.47 GB fixed (+10%), 10.85 -> 11.22 GB bursting
    // (+3%), so the margin went from +13.8% to +7.2%.
    c.target(
        gain >= 0.05,
        format!("TARGET: burst read {:+.1}% < +5%", gain * 100.0),
    );
    c.finish();
}

/// The TV app's allowance as `CacheBurst` grants it once memory is plentiful:
/// nothing until its first status poll, then 32 MiB more at each 5 s poll, up
/// to the 128 MiB burst in 15 s.
fn tv_allowance_ramp(mut scn: Scenario) -> Scenario {
    for (poll, total) in [32u64, 64, 96, 128].into_iter().enumerate() {
        let at = ticks::secs(5 * poll as u64);
        scn = scn.at(at, Action::BurstLimit { bytes: total << 20 });
    }
    scn
}

/// Cache burst on the TV profile: `hol_tv` at 32 MiB bursting to 128 MiB, over
/// its 120 s, reads at least 10% more than at a fixed 32 MiB, clean, both with
/// the whole allowance from the start and with it ramping up as the app grants
/// it ([`tv_allowance_ramp`]; +16% each measured over seeds 1-3).
#[test]
fn sim_hol_tv_burst() {
    let (seed, _) = scenario_seed();
    let mut c = Checks::new("sim_hol_tv_burst");
    let (mut base, mut burst, mut ramped) = (0u64, 0u64, 0u64);
    for s in seed..seed + 3 {
        let mut scn = apply_env(scenarios::hol_tv(s));
        scn.limits.check_every = 5000;
        let fixed = run(&scn);
        let grown = run(&scn.clone().burst(128 << 20));
        let ramp = run(&tv_allowance_ramp(scn.clone().burst(128 << 20)));
        c.clean(&fixed);
        c.clean(&grown);
        c.clean(&ramp);
        c.note(format!(
            "seed {s}: read {} MB at 32 MiB, {} MB bursting to 128 MiB, {} MB ramping",
            fixed.bytes.read_by_players / 1_000_000,
            grown.bytes.read_by_players / 1_000_000,
            ramp.bytes.read_by_players / 1_000_000
        ));
        base += fixed.bytes.read_by_players;
        burst += grown.bytes.read_by_players;
        ramped += ramp.bytes.read_by_players;
    }
    let gain = burst as f64 / base as f64 - 1.0;
    let ramp_gain = ramped as f64 / base as f64 - 1.0;
    c.note(format!(
        "burst reads {:+.1}% in all, {:+.1}% ramping",
        gain * 100.0,
        ramp_gain * 100.0
    ));
    c.target(
        gain >= 0.10,
        format!("TARGET: burst read {:+.1}% < +10%", gain * 100.0),
    );
    c.target(
        ramp_gain >= 0.10,
        format!(
            "TARGET: ramping burst read {:+.1}% < +10%",
            ramp_gain * 100.0
        ),
    );
    c.finish();
}

/// The burst shrinks without passing what is held and without stalling a
/// player (`scenarios::burst_shrink`): at once when the platform takes the
/// allowance back, and about 10 s after the last download-bound reader. With
/// the paced demand off (`burst_paced_secs` 0) it is back at the base then;
/// with it the 2 MB/s player beside the download keeps what its readahead
/// needs (about 20 s of it: 50 MiB), well below the 128 MiB the download had.
#[test]
fn sim_burst_shrink() {
    let (seed, _) = scenario_seed();
    let mut c = Checks::new("sim_burst_shrink");
    for paced in [false, true] {
        let mut scn = apply_env(scenarios::burst_shrink(seed));
        scn.limits.check_every = scn.limits.check_every.max(16);
        if !paced {
            scn.sched.burst_paced_secs = 0;
        }
        let rep = run(&scn);
        show(&rep);
        common(&mut c, &rep, true);
        let base = (32 << 20) / seedpipe_types::SLAB_LEN;
        let cap_at = |t: u64| {
            rep.timeline
                .iter()
                .find(|s| s.at == ticks::secs(t))
                .map_or(0, |s| s.cap_slabs)
        };
        let caps: Vec<u32> = (0..=60).map(cap_at).collect();
        c.note(format!("paced {paced}: cap by second (slabs): {caps:?}"));
        c.require(
            rep.budget.cap_below_held == 0,
            "the cap was lowered below what was held",
        );
        c.require(
            rep.timeline
                .iter()
                .all(|s| s.held_slabs <= s.cap_slabs + rep.memory.emergency_slabs),
            "held above the cap in effect plus the critical piece",
        );
        c.require(
            cap_at(19) > base,
            format!("no burst by 19 s: {}", cap_at(19)),
        );
        c.require(
            cap_at(23) == base,
            format!("cap {} slabs 3 s after the allowance went", cap_at(23)),
        );
        c.require(
            cap_at(35) > base,
            format!("no burst again by 35 s: {}", cap_at(35)),
        );
        if paced {
            let player = (64 << 20) / seedpipe_types::SLAB_LEN;
            c.require(
                cap_at(55) > base && cap_at(55) <= player,
                format!(
                    "cap {} slabs 15 s after the download closed, not the player's need",
                    cap_at(55)
                ),
            );
        } else {
            c.require(
                cap_at(55) == base,
                format!("cap {} slabs 15 s after the download closed", cap_at(55)),
            );
        }
        c.require(
            rep.readers.stalls == 0,
            format!("{} player stall(s)", rep.readers.stalls),
        );
    }
    c.finish();
}

/// The seek bench of the seek switches (DESIGN §8 "Seeks on slow swarms"):
/// `make(seed)` over seeds 1-9 with the switches on and off
/// (`scenarios::without_seek_fixes`, the scheduler before the seek fixes).
/// Every run is clean with no Fail and completes every seek; the mean seek p50
/// with the switches must be at most `p50_ratio` of the mean without (p90 at
/// most `p90_ratio`), and seed 1 is checked against the golden values.
fn seek_bench(name: &str, make: fn(u64) -> Scenario, p50_ratio: f64, p90_ratio: f64) {
    let (seed, use_golden) = scenario_seed();
    let mut c = Checks::new(name);
    let (mut on, mut off) = ([0.0f64; 2], [0.0f64; 2]);
    let seeds = seed..seed + 9;
    for s in seeds.clone() {
        let mut scn = apply_env(make(s));
        // Every event for the golden run, every 8th for the others.
        scn.limits.check_every = if s == seed { 1 } else { 8 };
        let base = run(&scenarios::without_seek_fixes(scn.clone()));
        let rep = run(&scn);
        if s == seed {
            show(&rep);
        }
        for r in [&rep, &base] {
            common(&mut c, r, true);
            c.require(
                r.seek_stats().count == 16 && r.incomplete_seeks(true) == 0,
                format!("seed {s}: {} of 16 seeks completed", r.seek_stats().count),
            );
        }
        let (a, b) = (rep.seek_stats(), base.seek_stats());
        c.note(format!(
            "seed {s}: seek p50 {:.0} ms p90 {:.0} ms max {:.0} ms (off: {:.0} / {:.0} / {:.0})",
            ms(a.p50),
            ms(a.p90),
            ms(a.max),
            ms(b.p50),
            ms(b.p90),
            ms(b.max)
        ));
        on[0] += ms(a.p50);
        on[1] += ms(a.p90);
        off[0] += ms(b.p50);
        off[1] += ms(b.p90);
        if s == seed && use_golden && !seek_fixes_off_by_env() {
            c.golden(&golden(name), &rep.golden_metrics(), 0.10);
        }
    }
    let n = seeds.count() as f64;
    c.note(format!(
        "mean seek p50 {:.0} ms p90 {:.0} ms; off {:.0} / {:.0} ms",
        on[0] / n,
        on[1] / n,
        off[0] / n,
        off[1] / n
    ));
    if seek_fixes_off_by_env() {
        // Both runs are the switches-off scheduler: there is no gain to check.
        c.note("SEEDPIPE_SIM_NO_SEEK_FIXES: on/off ratio targets skipped");
        c.finish();
        return;
    }
    c.target(
        on[0] <= off[0] * p50_ratio,
        format!(
            "TARGET: mean seek p50 {:.0} ms > {p50_ratio} x {:.0} ms without the seek switches",
            on[0] / n,
            off[0] / n
        ),
    );
    c.target(
        on[1] <= off[1] * p90_ratio,
        format!(
            "TARGET: mean seek p90 {:.0} ms > {p90_ratio} x {:.0} ms without the seek switches",
            on[1] / n,
            off[1] / n
        ),
    );
    c.finish();
}

/// The RT-G2 seek bench: 4 MiB closed ranges on a slow swarm behind a
/// 12 MiB/s link, TV profile (-35% p50 and -31% p90 measured over seeds 1-9).
#[test]
fn sim_seek_tv() {
    seek_bench("sim_seek_tv", |s| scenarios::seek_tv(s, true), 0.75, 0.9);
}

/// The same with open ranges the client abandons after 4 MiB. The TV
/// profile's read-ahead gate (`seek_ra_gate`) keeps readahead out of the
/// head's way after each seek, so the seek must be no slower than without
/// the seek switches (-30% p50 measured over seeds 1-15).
#[test]
fn sim_seek_tv_open() {
    seek_bench(
        "sim_seek_tv_open",
        |s| scenarios::seek_tv(s, false),
        1.0,
        1.05,
    );
}

/// The seek bench on the desktop profile: 80 peers behind a 40 MB/s link
/// (-19% p50 and -30% p90 measured).
#[test]
fn sim_seek_desktop() {
    seek_bench(
        "sim_seek_desktop",
        |s| scenarios::seek_desktop(s, true),
        0.9,
        0.9,
    );
}

/// Mean seek p50, p90 (ms), MiB downloaded and chain time (s: from the first
/// open until the last seek's unit was readable) of `make` over 9 seeds with
/// the platform's TV burst, as shipped and as it ran before the read-ahead
/// gate and the burst gates (both off: `SchedConfig::without_seek_gate`,
/// `without_burst_gate`). Every run must be clean, with no Fail and every seek
/// complete; seed 1 is checked against `golden_name` if given, with invariants
/// checked after every event (else every `check_every`).
fn gate_bench(
    c: &mut Checks,
    make: fn(u64) -> Scenario,
    golden_name: Option<&str>,
    check_every: u32,
) -> [[f64; 4]; 2] {
    let (seed, use_golden) = scenario_seed();
    let mut acc = [[0.0f64; 4]; 2];
    let seeds = seed..seed + 9;
    for s in seeds.clone() {
        let mut scn = tv_allowance_ramp(apply_env(make(s)).burst(128 << 20));
        scn.limits.check_every = if s == seed && golden_name.is_some() {
            1
        } else {
            check_every
        };
        let mut off = scn.clone();
        off.sched = off.sched.without_seek_gate().without_burst_gate();
        let rep = run(&scn);
        let base = run(&off);
        if s == seed {
            show(&rep);
        }
        let [a_on, a_off] = &mut acc;
        for (r, a) in [(&rep, a_on), (&base, a_off)] {
            common(c, r, true);
            c.require(
                r.seek_stats().count == 16 && r.incomplete_seeks(true) == 0,
                format!("seed {s}: {} of 16 seeks completed", r.seek_stats().count),
            );
            let st = r.seek_stats();
            let start = r.seeks.first().map_or(0, |x| x.opened_at);
            let chain = r
                .seeks
                .iter()
                .filter_map(|x| x.latency.map(|l| x.opened_at + l))
                .max()
                .unwrap_or(0);
            a[0] += ms(st.p50);
            a[1] += ms(st.p90);
            a[2] += r.bytes.downloaded as f64 / MIB as f64;
            a[3] += ticks::as_secs_f64(chain.saturating_sub(start));
        }
        c.note(format!(
            "seed {s}: seek p50 {:.0} ms p90 {:.0} ms, {} MiB down (gates off: {:.0} / {:.0} ms, {} MiB), {} gated",
            ms(rep.seek_stats().p50),
            ms(rep.seek_stats().p90),
            rep.bytes.downloaded >> 20,
            ms(base.seek_stats().p50),
            ms(base.seek_stats().p90),
            base.bytes.downloaded >> 20,
            rep.sched.gated_seeks,
        ));
        if s == seed
            && use_golden
            && !seek_fixes_off_by_env()
            && let Some(name) = golden_name
        {
            c.golden(&golden(name), &rep.golden_metrics(), 0.10);
        }
    }
    let n = seeds.count() as f64;
    for a in &mut acc {
        for v in a.iter_mut() {
            *v /= n;
        }
    }
    c.note(format!(
        "mean seek p50 {:.0} ms p90 {:.0} ms, {:.0} MiB down, chain {:.1} s; gates off {:.0} / {:.0} ms, {:.0} MiB, {:.1} s",
        acc[0][0], acc[0][1], acc[0][2], acc[0][3], acc[1][0], acc[1][1], acc[1][2], acc[1][3]
    ));
    acc
}

/// The RT-G2 open-range seek bench behind the Wi-Fi downlink model
/// (`scenarios::wifi_downlink`: a 300 ms bottleneck queue, 500 ms of each
/// peer's upload that a Cancel cannot reach), which reproduces the box's
/// open/closed gap (1.58x in the sim over 15 seeds, 1.65x on the box). The
/// read-ahead gate keeps the readahead out of the head's way: seek p50 and p90
/// at most 0.8 and 0.85 of the gates off, and at most 0.7 of its download
/// (seeds 1-15: 1272/1495 -> 882/1086 ms, 294 -> 168 MiB).
#[test]
fn sim_seek_tv_open_wifi() {
    let mut c = Checks::new("sim_seek_tv_open_wifi");
    let [on, off] = gate_bench(
        &mut c,
        |s| scenarios::wifi_downlink(scenarios::seek_tv(s, false)),
        Some("sim_seek_tv_open_wifi"),
        64,
    );
    if seek_fixes_off_by_env() {
        c.note("SEEDPIPE_SIM_NO_SEEK_FIXES: gate targets skipped");
        c.finish();
        return;
    }
    c.target(
        on[0] <= 0.8 * off[0] && on[1] <= 0.85 * off[1],
        format!(
            "TARGET: mean seek p50/p90 {:.0}/{:.0} ms, gates off {:.0}/{:.0} ms",
            on[0], on[1], off[0], off[1]
        ),
    );
    c.target(
        on[2] <= 0.7 * off[2],
        format!(
            "TARGET: {:.0} MiB downloaded, gates off {:.0} MiB",
            on[2], off[2]
        ),
    );
    c.finish();
}

/// Open-range seeks that each read 32 MiB (`scenarios::long_reads`: a player
/// filling its buffer after the seek) on the TV seek bench: the gate must
/// still speed up the seek (p50 at most 0.85 of the gates off) and cost the
/// buffer fill at most 3% (the chain of 16 seeks; seeds 1-15: 63.6 -> 64.3 s).
#[test]
fn sim_seek_open_long_reads() {
    let mut c = Checks::new("sim_seek_open_long_reads");
    let [on, off] = gate_bench(
        &mut c,
        |s| scenarios::long_reads(scenarios::seek_tv(s, false)),
        None,
        256,
    );
    if seek_fixes_off_by_env() {
        c.note("SEEDPIPE_SIM_NO_SEEK_FIXES: gate targets skipped");
        c.finish();
        return;
    }
    c.target(
        on[0] <= 0.85 * off[0],
        format!(
            "TARGET: mean seek p50 {:.0} ms, gates off {:.0} ms",
            on[0], off[0]
        ),
    );
    c.target(
        on[3] <= 1.03 * off[3],
        format!("TARGET: chain {:.1} s, gates off {:.1} s", on[3], off[3]),
    );
    c.finish();
}

/// Mean over `seeds` of `metric` with the scheduler as shipped and with
/// `off` applied to it (every run clean, no Fail).
fn paired(
    c: &mut Checks,
    seeds: &[u64],
    make: impl Fn(u64) -> Scenario,
    off: impl Fn(seedpipe_sched::SchedConfig) -> seedpipe_sched::SchedConfig,
    metric: impl Fn(&SimReport) -> f64,
) -> (f64, f64) {
    let (mut on, mut base) = (0.0, 0.0);
    for &s in seeds {
        let mut scn = apply_env(make(s));
        scn.limits.check_every = 1024;
        let mut o = scn.clone();
        o.sched = off(o.sched);
        for (scn, acc) in [(&scn, &mut on), (&o, &mut base)] {
            let rep = run(scn);
            common(c, &rep, true);
            *acc += metric(&rep);
        }
    }
    let n = seeds.len() as f64;
    (on / n, base / n)
}

fn mean_seek_ms(rep: &SimReport) -> f64 {
    let lat: Vec<f64> = rep
        .seeks
        .iter()
        .filter(|x| !x.initial)
        .filter_map(|x| x.latency.map(ms))
        .collect();
    lat.iter().sum::<f64>() / lat.len().max(1) as f64
}

fn peak_cap_mib(rep: &SimReport) -> f64 {
    (rep.memory.peak_cap_slabs as u64 * seedpipe_types::SLAB_LEN as u64) as f64 / MIB as f64
}

fn read_mb(rep: &SimReport) -> f64 {
    rep.bytes.read_by_players as f64 / 1e6
}

/// Review regression (burst gates on a seeking player): only a seek storm (a
/// seek after a run under `burst_min_run` that read under
/// `burst_min_run_bytes`) holds the burst back. On `dup_mixed` (a seek every
/// 6 s, desktop 256 MiB burst) the first version of the burst gates held
/// every seek's reader for 5 s and the mean seek rose 14.5% over 15 seeds; it
/// must stay within 6% of the burst gates off over the same 15 (+3.3%; six
/// seeds scatter by more than the margin). `large_pieces_small_cap` (a
/// seek every 8 s) waited 12.9% longer; within 4%. The seek storm keeps its
/// memory gain.
#[test]
fn sim_burst_gates_spare_seeking_players() {
    let mut c = Checks::new("sim_burst_gates_spare_seeking_players");
    let off = |c: seedpipe_sched::SchedConfig| c.without_burst_gate();
    let seeds: Vec<u64> = (1..=15).collect();
    let (on, base) = paired(
        &mut c,
        &seeds,
        |s| scenarios::dup_mixed(s).burst(256 * MIB),
        off,
        mean_seek_ms,
    );
    c.note(format!(
        "dup_mixed mean seek {on:.0} ms, burst gates off {base:.0} ms"
    ));
    c.target(
        on <= 1.06 * base,
        format!("TARGET: dup_mixed mean seek {on:.0} ms > 1.06 x {base:.0} ms"),
    );
    let wait = |r: &SimReport| r.readers.waits.iter().map(|w| w.1).sum::<Tick>() as f64;
    let (on, base) = paired(
        &mut c,
        &seeds,
        |s| scenarios::large_pieces_small_cap(s).burst(256 * MIB),
        off,
        wait,
    );
    c.target(
        on <= 1.04 * base,
        format!(
            "TARGET: large_pieces_small_cap reader wait {:.1} s > 1.04 x {:.1} s",
            on / 1e6,
            base / 1e6
        ),
    );
    let (on, base) = paired(
        &mut c,
        &seeds[..3],
        |s| scenarios::seek_storm(s).burst(256 * MIB),
        off,
        peak_cap_mib,
    );
    c.note(format!(
        "seek_storm peak cap {on:.0} MiB, burst gates off {base:.0} MiB"
    ));
    c.target(
        on <= 80.0,
        format!("TARGET: seek_storm peak cap {on:.0} MiB > 80 MiB"),
    );
    c.finish();
}

/// Review regression (`burst_room_ahead`): a peer with room but nothing past
/// the reader's readahead (a leecher holding only the first 2 MiB) must not
/// hold the `burst_need_room` gate open. The first version of the burst gates
/// let the burst grow to its 256 MiB limit on `uniform_slow_capped` with one
/// such peer (as with the gates off); it must stay under 0.6 of that.
#[test]
fn sim_burst_room_ignores_a_peer_with_nothing_ahead() {
    // The first 8 pieces: 2 MiB of the 4 GiB file.
    const FIRST_PIECES: std::ops::Range<u32> = 0..8;
    use seedpipe_testkit::spec::{Holdings, PeerSpec};
    let mut c = Checks::new("sim_burst_room_ignores_a_peer_with_nothing_ahead");
    let make = |s| {
        scenarios::uniform_slow_capped(s).burst(256 * MIB).peer(
            PeerSpec::seeder(1_000_000, ticks::ms(60))
                .holdings(Holdings::Pieces(vec![FIRST_PIECES])),
        )
    };
    let (on, base) = paired(
        &mut c,
        &[1, 2, 3],
        make,
        |c| c.without_burst_gate(),
        peak_cap_mib,
    );
    c.note(format!(
        "peak cap {on:.0} MiB, burst gates off {base:.0} MiB"
    ));
    c.target(
        on <= 0.6 * base,
        format!("TARGET: peak cap {on:.0} MiB > 0.6 x {base:.0} MiB"),
    );
    c.finish();
}

/// Review regressions (playback start and drains misread as seeks): a
/// download-bound reader that drains verified pieces in one throttled move
/// (`drain_is_playback`; `hol_connected` seed 10 read 6.4% less with the first
/// version of the burst gates) and a player's reopen near the start after a
/// container probe (`start_probe_bytes`: `bytes=0-`, the index 2 MiB before
/// the end at +300 ms, back to 64 KiB at +600 ms; seeds 1 and 12 read 9% and
/// 6% less) keep the burst a playback start gets: they read as much as with
/// `burst_min_run` off.
#[test]
fn sim_drain_and_probe_are_playback() {
    let mut c = Checks::new("sim_drain_and_probe_are_playback");
    let off = |c: seedpipe_sched::SchedConfig| seedpipe_sched::SchedConfig {
        burst_min_run: 0,
        ..c
    };
    let (on, base) = paired(
        &mut c,
        &[10],
        |s| scenarios::hol_connected(s).burst(256 * MIB),
        off,
        read_mb,
    );
    c.target(
        on >= 0.995 * base,
        format!("TARGET: drain: read {on:.0} MB < {base:.0} MB"),
    );
    let probe = |s| {
        let mut scn = scenarios::hol_connected(s).burst(256 * MIB);
        let open = scn
            .script
            .iter()
            .find(|(_, a)| matches!(a, Action::Open { .. }))
            .map_or(0, |x| x.0);
        let eof = scn.files[0] - 2 * MIB;
        scn = scn
            .at(
                open + ticks::ms(300),
                Action::Seek {
                    player: 0,
                    off: eof,
                },
            )
            .at(
                open + ticks::ms(600),
                Action::Seek {
                    player: 0,
                    off: 64 << 10,
                },
            );
        scn.script.sort_by_key(|x| x.0);
        scn
    };
    let (on, base) = paired(&mut c, &[1, 12], probe, off, read_mb);
    c.target(
        on >= 0.995 * base,
        format!("TARGET: probe: read {on:.0} MB < {base:.0} MB"),
    );
    c.finish();
}

/// Review regression (`seek_ra_gate_max_rate`): the TV gate only pays where
/// readahead and the head share a link the swarm can fill. `dup_mixed` with
/// the TV profile and no downlink limit (its swarm peaks near 18 MB/s) made
/// the mean seek 4.5% slower with the first version of the gate; once the
/// torrent has downloaded faster than 14 MB/s the gate stays open, so seeks
/// are within 3% of the gate off. Behind a 12 MiB/s link the gate still pays.
#[test]
fn sim_seek_gate_off_on_a_fast_link() {
    let mut c = Checks::new("sim_seek_gate_off_on_a_fast_link");
    let tv = |s| {
        let mut scn = tv_allowance_ramp(scenarios::dup_mixed(s).burst(128 * MIB));
        scn.sched = seedpipe_sched::SchedConfig::tv();
        scn
    };
    let seeds: Vec<u64> = (1..=6).collect();
    let off = |c: seedpipe_sched::SchedConfig| c.without_seek_gate();
    let (on, base) = paired(&mut c, &seeds, tv, off, mean_seek_ms);
    c.note(format!(
        "uncapped: mean seek {on:.0} ms, gate off {base:.0} ms"
    ));
    c.target(
        on <= 1.03 * base,
        format!("TARGET: uncapped mean seek {on:.0} ms > 1.03 x {base:.0} ms"),
    );
    let wifi = |s| {
        let mut scn = tv(s);
        scn.net.downlink = Some(12 * MIB);
        scenarios::wifi_downlink(scn)
    };
    let (on, base) = paired(&mut c, &seeds, wifi, off, mean_seek_ms);
    c.note(format!(
        "12 MiB/s link: mean seek {on:.0} ms, gate off {base:.0} ms"
    ));
    c.target(
        on <= base,
        format!("TARGET: 12 MiB/s link mean seek {on:.0} ms > {base:.0} ms"),
    );
    c.finish();
}

/// A player that reads the file in back-to-back closed 2 MiB ranges at
/// 1.5 MB/s on the seek-bench swarm (`scenarios::chunked_tv`), seeds 1-6
/// with the seek switches on and off. Each chunk after the first carries the
/// stream on, so `range_end` must not stop its readahead at the chunk's end
/// (that made every chunk start cold: 24 stalls and 4.6 s stalled against 3
/// and 0.1 s off). With the switches it may stall at most 1 s more in total
/// and must read at least 95% of what it reads without them.
#[test]
fn sim_chunked_closed_ranges() {
    let (seed, _) = scenario_seed();
    let mut c = Checks::new("sim_chunked_tv");
    let (mut on, mut off) = ((0u64, 0 as Tick, 0u64), (0u64, 0 as Tick, 0u64));
    for s in seed..seed + 6 {
        let mut scn = apply_env(scenarios::chunked_tv(s, 2 * MIB));
        scn.limits.check_every = 16;
        let base = run(&scenarios::without_seek_fixes(scn.clone()));
        let rep = run(&scn);
        for (r, acc) in [(&rep, &mut on), (&base, &mut off)] {
            common(&mut c, r, true);
            acc.0 += r.readers.stalls;
            acc.1 += r.readers.stall_time;
            acc.2 += r.bytes.read_by_players;
        }
        c.note(format!(
            "seed {s}: stalls {} ({:.1} s), read {} MB (off: {} ({:.1} s), {} MB)",
            rep.readers.stalls,
            ms(rep.readers.stall_time) / 1e3,
            rep.bytes.read_by_players / 1_000_000,
            base.readers.stalls,
            ms(base.readers.stall_time) / 1e3,
            base.bytes.read_by_players / 1_000_000,
        ));
    }
    c.note(format!(
        "total stalls {} ({:.1} s), read {} MB; off {} ({:.1} s), {} MB",
        on.0,
        ms(on.1) / 1e3,
        on.2 / 1_000_000,
        off.0,
        ms(off.1) / 1e3,
        off.2 / 1_000_000
    ));
    c.target(
        on.1 <= off.1 + ticks::secs(1),
        format!(
            "chunked player stalled {:.1} s with the seek switches, {:.1} s without",
            ms(on.1) / 1e3,
            ms(off.1) / 1e3
        ),
    );
    c.target(
        on.2 as f64 >= 0.95 * off.2 as f64,
        format!(
            "chunked player read {} MB with the seek switches, {} MB without",
            on.2 / 1_000_000,
            off.2 / 1_000_000
        ),
    );
    c.finish();
}

/// A player-paced reader on the TV profile on a swarm that stalls for 15-30 s
/// at a time (`scenarios::paced_tv_bursty`), seeds 1-6, at a fixed 32 MiB and
/// bursting toward 128 MiB as the TV app grants it, with and without the
/// paced demand (`burst_paced_secs`). Without it the burst grows only while
/// the player refills its buffer after a stall and shrinks 10 s later, so
/// the next stall finds a short readahead: 6 stalls, 45.6 s (fixed 32 MiB:
/// 17, 109.9 s); with it 2 stalls, 1.2 s, the mean cap 58 -> 68 MiB. The
/// stall time with it must stay under half of that without.
#[test]
fn sim_paced_tv_bursty() {
    let (seed, _) = scenario_seed();
    let mut c = Checks::new("sim_paced_tv_bursty");
    let names = ["fixed 32 MiB", "burst, paced off", "burst"];
    let mut tot = [(0u64, 0 as Tick, 0f64, 0f64); 3];
    for s in seed..seed + 6 {
        let mut scn = apply_env(scenarios::paced_tv_bursty(s));
        scn.limits.check_every = 1024;
        let fixed = run(&scn);
        let mut off = tv_allowance_ramp(scn.clone().burst(128 * MIB));
        off.sched.burst_paced_secs = 0;
        let off = run(&off);
        let on = run(&tv_allowance_ramp(scn.clone().burst(128 * MIB)));
        let mut line = format!("seed {s}:");
        for (i, r) in [&fixed, &off, &on].into_iter().enumerate() {
            common(&mut c, r, true);
            let mean_cap = r
                .timeline
                .iter()
                .map(|x| f64::from(x.cap_slabs))
                .sum::<f64>()
                / r.timeline.len().max(1) as f64
                * f64::from(seedpipe_types::SLAB_LEN)
                / MIB as f64;
            tot[i].0 += r.readers.stalls;
            tot[i].1 += r.readers.stall_time;
            tot[i].2 = tot[i].2.max(peak_cap_mib(r));
            tot[i].3 += mean_cap / 6.0;
            line += &format!(
                " [{}] {} stalls {:.1} s, cap peak {:.0} mean {:.0} MiB;",
                names[i],
                r.readers.stalls,
                ms(r.readers.stall_time) / 1e3,
                peak_cap_mib(r),
                mean_cap
            );
        }
        c.note(line);
    }
    for (name, t) in names.iter().zip(&tot) {
        c.note(format!(
            "{name}: {} stalls {:.1} s, cap peak {:.0} MiB, mean {:.0} MiB",
            t.0,
            ms(t.1) / 1e3,
            t.2,
            t.3
        ));
    }
    c.target(
        2 * tot[2].1 <= tot[1].1,
        format!(
            "TARGET: stalled {:.1} s with the paced demand, {:.1} s without",
            ms(tot[2].1) / 1e3,
            ms(tot[1].1) / 1e3
        ),
    );
    c.finish();
}

/// Mean startup and seek time (ms) and duplicate share (%) of `cold_start_tv`
/// (with `edit` applied) over 15 seeds, each start noted beside what its
/// swarm could give at best.
fn cold_start(c: &mut Checks, edit: fn(Scenario) -> Scenario, label: &str) -> [f64; 3] {
    let (seed, _) = scenario_seed();
    let mut acc = [0.0f64; 3];
    let mut worst = [0.0f64; 2];
    let seeds = seed..seed + 15;
    for s in seeds.clone() {
        let mut scn = edit(apply_env(scenarios::cold_start_tv(s)).burst(128 << 20));
        scn.limits.check_every = if s == seed { 1 } else { 64 };
        let rep = run(&scn);
        if s == seed && label == "on" {
            show(&rep);
        }
        common(c, &rep, true);
        let (start, seek) = (rep.startup_stats(), rep.seek_stats());
        c.require(
            start.count == 1 && seek.count == 4,
            format!("{label} seed {s}: start or seek never completed"),
        );
        acc[0] += ms(start.max);
        acc[1] += ms(seek.mean);
        acc[2] += rep.dup_pct();
        worst[0] = worst[0].max(ms(start.max));
        worst[1] = worst[1].max(ms(seek.max));
        // The swarm's own limit: every unchoked peer at its rate from the
        // moment it unchokes, capped by the link.
        let ideal = {
            let link = scn.net.downlink.unwrap_or(u64::MAX) as f64;
            let mut ev: Vec<(f64, f64)> = scn
                .peers
                .iter()
                .map(|p| {
                    let t = (p.join_at + p.choke.unchoke_delay + p.rtt) as f64 / 1e6;
                    (t.max(0.2), p.rate as f64)
                })
                .collect();
            ev.sort_by(|a, b| a.0.total_cmp(&b.0));
            let (mut t, mut rate, mut left) = (0.2f64, 0.0f64, scenarios::COLD_START_READ as f64);
            let mut i = 0;
            loop {
                let next = ev.get(i).map_or(f64::INFINITY, |e| e.0);
                let r = rate.min(link);
                if r > 0.0 && left / r <= next - t {
                    break (t + left / r - 0.2) * 1000.0;
                }
                left -= r * (next - t);
                t = next;
                rate += ev[i].1;
                i += 1;
            }
        };
        c.note(format!(
            "{label} seed {s}: start {:.0} ms (swarm limit {ideal:.0}) seek {:.0} ms dup {:.1}%",
            ms(start.max),
            ms(seek.mean),
            rep.dup_pct()
        ));
    }
    let n = seeds.count() as f64;
    let mean = acc.map(|v| v / n);
    c.note(format!(
        "{label}: mean start {:.0} ms (worst {:.0}) seek {:.0} ms (worst {:.0}) dup {:.1}%",
        mean[0], worst[0], mean[1], worst[1], mean[2]
    ));
    mean
}

/// A cold start on the TV profile as the RT-G2 saw it (4 MiB pieces, peers
/// connecting over 8 s, most of them slow) and four seeks once nearly all
/// are connected. Judging a peer with no rate yet as a slow one (`unproven_ratio`)
/// and doubling a new peer's depth only while it drains it
/// (`slow_start_drain`) must cut the first 24 MiB's wait to at most 0.92 of
/// the rules off, with no slower seek and no more duplicates (15 seeds:
/// 8073 -> 7023 ms, seeks 2987 -> 2879 ms, duplicates 4.9% -> 4.2%).
#[test]
fn sim_cold_start_tv() {
    let mut c = Checks::new("sim_cold_start_tv");
    let on = cold_start(&mut c, |s| s, "on");
    let off = cold_start(
        &mut c,
        |mut s| {
            s.sched.slow_start_drain = 0.0;
            s.sched.unproven_ratio = 0.0;
            s
        },
        "off",
    );
    c.target(
        on[0] <= 0.92 * off[0],
        format!(
            "TARGET: mean start {:.0} ms, {:.0} ms with the rules off",
            on[0], off[0]
        ),
    );
    c.target(
        on[1] <= 1.02 * off[1] && on[2] <= off[2] + 0.5,
        format!(
            "TARGET: mean seek {:.0} ms and {:.1}% duplicates, {:.0} ms and {:.1}% with the rules off",
            on[1], on[2], off[1], off[2]
        ),
    );
    c.finish();
}

/// Mean wait before play (s), early stalls per run and early stall time per
/// run (s) for `ask` on `case` over seeds `seed..seed + n`: "1080" and "4k"
/// are `cold_start_tv` with a 2.5 or 8.6 MB/s player, "slow" is
/// `slow_swarm`, "tail" `long_tail_tv`, all on the TV's 32-64 MiB bursting
/// to 128 MiB, 180 s.
fn auto_buffer_case(c: &mut Checks, case: &str, ask: seedpipe_sched::BufferAsk) -> [f64; 3] {
    let (seed, _) = scenario_seed();
    let n = 8;
    let mut acc = [0.0f64; 3];
    for s in seed..seed + n {
        let mut scn = match case {
            "1080" | "4k" => {
                let mut scn = scenarios::cold_start_tv(s);
                let rate = if case == "4k" { 8_600_000 } else { 2_500_000 };
                scn.players[0] = PlaySpec::player(rate);
                scn
            }
            "slow" => scenarios::slow_swarm(s, 32 * MIB),
            _ => scenarios::long_tail_tv(s).cap(32 * MIB),
        };
        scn = apply_env(scn).burst(128 << 20);
        scn.duration = ticks::secs(180);
        scn.limits.check_every = 64;
        scn.players[0] = scn.players[0].clone().prebuffer(ask);
        let rep = run(&scn);
        common(c, &rep, true);
        let r = &rep.readers;
        c.require(
            !r.play_starts.is_empty(),
            format!("{case} {ask:?} seed {s}: playback never started"),
        );
        acc[0] += r.play_starts.first().map_or(0.0, |&t| ms(t) / 1000.0);
        acc[1] += r.early_stalls as f64;
        acc[2] += ms(r.early_stall_time) / 1000.0;
    }
    acc.map(|v| v / n as f64)
}

#[test]
fn sim_auto_buffer_tv() {
    use seedpipe_sched::BufferAsk;
    let mut c = Checks::new("sim_auto_buffer_tv");
    for case in ["1080", "4k", "slow", "tail"] {
        let fixed = auto_buffer_case(&mut c, case, BufferAsk::Secs(10.0));
        let auto = auto_buffer_case(&mut c, case, BufferAsk::Auto);
        eprintln!(
            "{case:5} wait {:5.2} s, early stalls {:5.2} for {:5.2} s; fixed 10 s: {:5.2} s, {:5.2} for {:5.2} s",
            auto[0], auto[1], auto[2], fixed[0], fixed[1], fixed[2]
        );
        let line = |what: &str| {
            format!(
                "TARGET: {case}: {what} (Auto waits {:.2} s, {:.2} early stalls for {:.2} s; fixed 10 s {:.2} s, {:.2} for {:.2} s)",
                auto[0], auto[1], auto[2], fixed[0], fixed[1], fixed[2]
            )
        };
        if case == "tail" {
            // Slower than the media: wait longer, stall less early on.
            c.target(
                auto[2] <= 0.9 * fixed[2],
                line("early stall time 10% below fixed"),
            );
        } else {
            // Faster than (or as fast as) the media: start sooner, stall no more.
            c.target(auto[0] <= 0.85 * fixed[0], line("starts 15% sooner"));
            c.target(
                auto[1] <= fixed[1] + 0.2 && auto[2] <= fixed[2] + 0.1,
                line("no more early stalls"),
            );
        }
    }
    c.finish();
}
