//! Run one preset scenario and print its report:
//! `cargo run --release -p seedpipe-testkit --example sim_run -- seek_storm [seed] [check_every] [--json] [--legacy]`
//!
//! `--legacy` turns the fast-seeder behaviours off (`scenarios::legacy`), which
//! reproduces the 0.7.0 scheduler; `--no-seek-fixes` turns only the seek
//! switches off (`scenarios::without_seek_fixes`, the scheduler before the
//! seek fixes).
//!
//! `SEEK_OFF=rearm,rescue,crit,end,own,gate,gurg` turns single seek switches off
//! (`gate`: the read-ahead gate after open-range seeks, `gurg`: only its cap
//! on the urgent span), `SEEK_ON=carry` turns `seek_rate_carry` on.
//! `BURST_OFF=run,room` turns the burst gates off (`burst_min_run`,
//! `burst_need_room`). `GATE_KIB`, `RAMP`, `RAMP2` and `HOLD_MS` set the
//! read-ahead gate's size, ramps and hold. `LINKQ_MS` and `SENDBUF_MS` set the
//! downlink model (`NetConfig::link_queue`, `NetConfig::send_buffer`).
//! `CAP_MIB=<n>` and `DUR=<secs>` in the environment override the preset's
//! cache cap and duration; `BURST_MIB=<n>` lets the cap burst up to n MiB
//! while a reader is download-bound (`Scenario::burst`), and
//! `BURST_SECS=<s>` sets the burst's readahead target in seconds.
//!
//! Presets: seek_storm, dup_mixed, large_pieces_small_cap, fifo_ignore_cancel,
//! zero_holders, dead_holder, random_mix, seq_download, hol_connected, hol_desktop,
//! hol_tv, uniform_slow_capped, burst_shrink, slow_swarm (64 MiB), seek_tv, seek_tv_open,
//! seek_desktop, seek_desktop_open, the same four behind the Wi-Fi downlink
//! model (`scenarios::wifi_downlink`): seek_tv_wifi, seek_tv_open_wifi,
//! seek_desktop_wifi, seek_desktop_open_wifi, and the open seeks reading 32 MiB
//! each (`scenarios::long_reads`): seek_tv_open32, seek_desktop_open32.

use std::time::Instant;

use seedpipe_testkit::{run, scenarios};
use seedpipe_types::ticks;

/// A whole-number environment override, for sweeping a preset.
fn env_u64(key: &str) -> Option<u64> {
    std::env::var(key).ok()?.parse().ok()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let name = args.first().map_or("seek_storm", String::as_str);
    let seed = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(1);
    let make: fn(u64) -> seedpipe_testkit::Scenario = match name {
        "seek_storm" => scenarios::seek_storm,
        "dup_mixed" => scenarios::dup_mixed,
        "large_pieces_small_cap" => scenarios::large_pieces_small_cap,
        "fifo_ignore_cancel" => scenarios::fifo_ignore_cancel,
        "zero_holders" => scenarios::zero_holders,
        "dead_holder" => scenarios::dead_holder,
        "random_mix" => scenarios::random_mix,
        "seq_download" => scenarios::seq_download_small_pieces,
        "hol_connected" => scenarios::hol_connected,
        "hol_desktop" => scenarios::hol_desktop,
        "hol_tv" => scenarios::hol_tv,
        "uniform_slow_capped" => scenarios::uniform_slow_capped,
        "burst_shrink" => scenarios::burst_shrink,
        "slow_swarm" => |s| scenarios::slow_swarm(s, 64 * 1024 * 1024),
        "seek_tv" => |s| scenarios::seek_tv(s, true),
        "seek_tv_open" => |s| scenarios::seek_tv(s, false),
        "seek_desktop" => |s| scenarios::seek_desktop(s, true),
        "seek_desktop_open" => |s| scenarios::seek_desktop(s, false),
        "seek_tv_wifi" => |s| scenarios::wifi_downlink(scenarios::seek_tv(s, true)),
        "seek_tv_open_wifi" => |s| scenarios::wifi_downlink(scenarios::seek_tv(s, false)),
        "seek_desktop_wifi" => |s| scenarios::wifi_downlink(scenarios::seek_desktop(s, true)),
        "seek_desktop_open_wifi" => |s| scenarios::wifi_downlink(scenarios::seek_desktop(s, false)),
        "seek_tv_open32" => |s| scenarios::long_reads(scenarios::seek_tv(s, false)),
        "seek_desktop_open32" => |s| scenarios::long_reads(scenarios::seek_desktop(s, false)),
        other => {
            eprintln!("unknown scenario {other}");
            std::process::exit(2);
        }
    };
    let mut scn = make(seed);
    if let Some(n) = args.get(2).and_then(|s| s.parse().ok()) {
        scn.limits.check_every = n;
    }
    scn.limits.strict = false;
    if let Some(mib) = env_u64("CAP_MIB") {
        scn = scn.cap(mib * 1024 * 1024);
    }
    if let Some(secs) = env_u64("DUR") {
        scn = scn.duration(ticks::secs(secs));
    }
    if let Some(mib) = env_u64("BURST_MIB") {
        scn = scn.burst(mib * 1024 * 1024);
    }
    if let (Some(b), Some(secs)) = (&mut scn.burst, env_u64("BURST_SECS")) {
        b.cfg.target_secs = secs as f64;
    }
    if args.iter().any(|a| a == "--legacy") {
        scn = scenarios::legacy(scn);
    }
    if args.iter().any(|a| a == "--no-seek-fixes") {
        scn = scenarios::without_seek_fixes(scn);
    }
    if let Some(m) = env_u64("CRIT_KIB") {
        scn.sched.critical_bytes = m * 1024;
    }
    if let Some(r) = std::env::var("OWN_RATIO").ok().and_then(|s| s.parse().ok()) {
        scn.sched.slow_eta_own = r;
    }
    if let Some(ms) = env_u64("LINKQ_MS") {
        scn.net.link_queue = ticks::ms(ms);
    }
    if let Some(ms) = env_u64("SENDBUF_MS") {
        scn.net.send_buffer = ticks::ms(ms);
    }
    if let Some(k) = env_u64("GATE_KIB") {
        scn.sched.seek_ra_gate = k * 1024;
    }
    if let Some(r) = std::env::var("RAMP").ok().and_then(|s| s.parse().ok()) {
        scn.sched.seek_ra_ramp = r;
    }
    if let Some(r) = std::env::var("RAMP2").ok().and_then(|s| s.parse().ok()) {
        scn.sched.seek_ra_ramp_after = r;
    }
    if let Some(ms) = env_u64("HOLD_MS") {
        scn.sched.seek_ra_hold = ticks::ms(ms);
    }
    for off in std::env::var("BURST_OFF").unwrap_or_default().split(',') {
        match off {
            "run" => scn.sched.burst_min_run = 0,
            "room" => scn.sched.burst_need_room = 0,
            _ => {}
        }
    }
    // `SEEK_OFF=rearm,rescue,crit,end,own,gate,gurg`: turn single seek switches off;
    // `SEEK_ON=carry` turns `seek_rate_carry` on.
    if std::env::var("SEEK_ON").is_ok_and(|v| v.split(',').any(|x| x == "carry")) {
        scn.sched.seek_rate_carry = true;
    }
    for off in std::env::var("SEEK_OFF").unwrap_or_default().split(',') {
        match off {
            "rearm" => scn.sched.urgent_rearm = false,
            "rescue" => scn.sched.seek_rescue = 0,
            "crit" => scn.sched.seek_critical_bytes = 0,
            "carry" => scn.sched.seek_rate_carry = false,
            "end" => scn.sched.range_end = false,
            "own" => scn.sched.slow_eta_own = 0.0,
            "gate" => scn.sched.seek_ra_gate = 0,
            "gurg" => scn.sched.seek_ra_gate_urgent = false,
            _ => {}
        }
    }
    let t = Instant::now();
    let rep = run(&scn);
    let wall = t.elapsed();
    if args.iter().any(|a| a == "--json") {
        println!("{}", rep.to_json());
    } else {
        print!("{}", rep.summary());
        println!(
            "   wall {:.2}s, {:.2} µs/event",
            wall.as_secs_f64(),
            wall.as_secs_f64() * 1e6 / rep.events.max(1) as f64
        );
    }
}
