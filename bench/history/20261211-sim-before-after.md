# Simulator before/after, 2026-12-11 (HEAD 9732639)

CPU-only runs of the deterministic scheduler simulator (`crates/testkit`). No network, no TV.

## How it was run

- A temporary example (`sim_before_after`, not committed; copy kept with the session notes) ran every preset below over seeds 1-15 in four configurations. Invariant checks every 5000 events (this changes no scheduler decision), non-strict. Whole run: about 55 s on 10 cores.
- Configurations:
  - **0.7.0**: `scenarios::legacy(...)`, the switches `legacy_switches_reproduce_0_7_0` checks byte for byte against 0.7.0.
  - **629cdd9 fast seeders**: `scenarios::without_seek_fixes(...)` with `bulk_readahead_share = readahead_share` and no burst. This is the 629cdd9 scheduler as the switches allow (seek switches off, R2b off, burst off).
  - **final (burst on)**: today's defaults with the burst the platform would allow. Desktop presets burst to 256 MiB. TV presets (hol_tv, slow_swarm, seek_tv*) burst to 128 MiB, ramped the way the TV app grants it (32 MiB more every 5 s, as `sim_hol_tv_burst` does).
  - **final, burst off**: today's defaults at the preset's fixed cap (what a low-RAM TV or `--cache-burst off` gets).
- Profiles as the presets define them: hol_tv and seek_tv* use `SchedConfig::tv()` and one hash thread; slow_swarm uses the default profile at 64 MiB (it models the TV stream, so it gets the TV burst).
- Columns: mean [min-max] across seeds. "read MB/s" = bytes read by the player / time from open until the last byte it read (whole-second samples); this matters for hol_desktop, where the final config reads the whole 4 GiB file before the 150 s end on every seed (so "read MB" is pinned at 4295 there and the rate is the fair comparison). "stall s" = total player stall time. "fast share" = share of all downloaded bytes sent by peers offering at least 4x the median peer rate (NA when no peer qualifies, as in uniform swarms). "peak held MiB" = most cache memory held at once. "chain s" (seek benches) = time from the first open until the last 4 MiB range was readable. "waste %" = downloaded bytes never used (dups, cancelled, abandoned, evicted unread).
- No run had a fail, an invariant violation, an abort or an incomplete seek.
- seek_tv_open and seek_tv_closed (and the desktop pair) are identical for 0.7.0 and 629cdd9: only the `range_end` seek switch uses the announced end.
- Raw rows: `20261211-sim-before-after.tsv` (660 rows: 11 presets x 4 configs x 15 seeds). Summary (seeds 1-9) in long form: `20261211-sim-before-after-summary.tsv`.

## Headline (seeds 1-9, means)

| scenario | metric | 0.7.0 | 629cdd9 | final (burst on) | final, burst off |
|---|---|---|---|---|---|
| hol_connected | read MB/s | 17.9 | 34.3 | 52.0 (+190%) | 37.1 |
| hol_desktop | read MB/s | 16.9 | 24.8 | 35.7 (+111%) | 25.4 |
| hol_tv | read MB/s | 8.2 | 10.3 | 12.8 (+56%) | 10.8 |
| uniform_slow_capped | read MB/s | 7.74 | 8.11 | 7.99 (+3%) | 8.08 |
| seq_download | read MB/s | 24.4 | 24.7 | 25.7 (+5%) | 25.0 |
| slow_swarm | stall s | 3.5 | 4.5 | 4.0 | 3.5 |
| seek_storm | seek p50/p90 s | 0.14/0.17 | 0.14/0.17 | 0.13/0.17 | 0.14/0.17 |
| seek_tv closed | seek p50/p90/max s | 1.21/1.51/1.80 | 1.23/1.41/1.46 | 0.76/1.01/1.09 | 0.76/0.99/1.08 |
| seek_tv open | seek p50/p90/max s | 1.21/1.51/1.80 | 1.23/1.41/1.46 | 1.11/1.27/1.32 | 1.11/1.27/1.32 |
| seek_desktop closed | seek p50/p90/max s | 0.72/1.05/1.77 | 0.72/1.10/1.22 | 0.57/0.69/0.97 | 0.56/0.70/0.96 |
| seek_desktop open | seek p50/p90/max s | 0.72/1.05/1.77 | 0.72/1.10/1.22 | 0.67/0.77/0.97 | 0.63/0.75/0.97 |

Seeds 1-15 give the same picture (tables at the end).

## What got worse

- **slow_swarm stall time** (2.5 MB/s stream on a ~2.8 MB/s swarm): 0.7.0 3.5 s, 629cdd9 4.5 s, final 4.0 s with burst, 3.5 s without (seeds 1-9). Over seeds 1-15: 3.0 / 4.4 / 4.3 / 4.1 s. The fast-seeder work (629cdd9) added about 1.4 s of stalling on average, and that looks real (worse than 0.7.0 on 11 of 15 seeds, better on 3; paired t about 2.5). The final build is closer to 0.7.0 and within noise (worse on 7 seeds, better on 6, equal on 2; paired mean +1.3 s, t about 1.5; burst off +1.1 s, t about 1.1), but it is the one scenario with no gain. Stall counts follow the same pattern (9.9 / 14.9 / 12.9 / 12.2 over 1-15).
- **Burst memory with little or no gain**: seek_storm (a 1 MB/s player on 8 fast seeders) holds 158 MiB [125-195] with burst on vs 64 MiB, for no seek change. uniform_slow_capped holds 239 MiB vs 64 and reads 1% less (7.99 vs 8.08 MB/s; seed 4 dropped 7.30 -> 6.72). slow_swarm holds 87 MiB [80-100] vs 64 for no fewer stalls (4.0 vs 3.5 s). The burst grows whenever the reader is download-bound, which includes seek bursts and a swarm that cannot keep up.
- **Open-range seek waste**: seek_tv_open waste 13.7% (0.7.0) -> 20.8% (final); seek_desktop_open 12.9% -> 19.7% (17.5% burst off). Closed ranges dropped to about 4%. Open ranges cannot tell the scheduler where they end, so readahead past the 4 MiB the client takes is thrown away; seek latency still improved.
- **seek_desktop max, seed 3**: 2.34 s (burst on) / 2.46 s (off) vs 1.5 s or less on 629cdd9; 0.7.0 had 2.34 s on that seed too. One seek on one seed; the mean max still fell 1.77 -> 0.97 s.
- **Fast-seeder share falls with burst** (hol_connected 0.88 -> 0.65, hol_desktop 0.77 -> 0.45, hol_tv 0.31 -> 0.24) while reads rise: with more cache, the slow peers have more read-ahead to fill and deliver more of it. Not a loss, but the share is no longer a clean measure of "uses the fast seeders" once burst is on.
- Small: hol_tv startup p50 1.25 -> 1.31 s, hol_desktop 1.07 -> 1.08 s (final, with or without burst); seek_desktop_open p50 is 0.04 s slower with burst than without (0.67 vs 0.63).

## Tables, seeds 1-9

### hol_connected

| config | read MB/s | read MB | stall s | stalls | startup p50 s | fast share | peak held MiB | waste % | slow drops |
|---|---|---|---|---|---|---|---|---|---|
| 0.7.0 | 17.94 [6.42-27.05] | 520 [186-784] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.06 [0.82-1.25] | 0.46 [0.09-0.65] | 64 [64-64] | 2.8 [1.8-5.8] | 0 [0-0] |
| 629cdd9 fast seeders | 34.30 [29.68-38.75] | 995 [861-1124] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.06 [0.82-1.25] | 0.88 [0.81-0.92] | 64 [64-64] | 0.9 [0.6-1.2] | 0 [0-0] |
| final (burst on) | 52.04 [49.08-54.26] | 1509 [1423-1574] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.02 [0.82-1.18] | 0.65 [0.60-0.70] | 256 [256-256] | 0.3 [0.2-0.5] | 0 [0-0] |
| final, burst off | 37.13 [32.98-39.80] | 1077 [956-1154] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.02 [0.82-1.18] | 0.90 [0.87-0.93] | 64 [64-64] | 0.6 [0.4-0.7] | 0 [0-0] |

### hol_desktop

| config | read MB/s | read MB | stall s | stalls | startup p50 s | fast share | peak held MiB | waste % | slow drops |
|---|---|---|---|---|---|---|---|---|---|
| 0.7.0 | 16.90 [16.30-18.22] | 2519 [2429-2715] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.07 [0.81-1.26] | 0.00 [0.00-0.00] | 64 [64-64] | 1.0 [0.9-1.1] | 0 [0-0] |
| 629cdd9 fast seeders | 24.83 [18.59-30.46] | 3652 [2770-4295] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.07 [0.81-1.26] | 0.77 [0.54-0.87] | 64 [64-64] | 0.8 [0.6-1.2] | 35 [26-50] |
| final (burst on) | 35.70 [30.04-39.40] | 4295 [4295-4295] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.08 [0.81-1.34] | 0.45 [0.31-0.55] | 256 [256-256] | 0.6 [0.4-1.0] | 35 [23-51] |
| final, burst off | 25.39 [20.04-31.12] | 3711 [2985-4295] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.08 [0.81-1.34] | 0.72 [0.46-0.84] | 64 [64-64] | 0.8 [0.5-1.3] | 32 [26-43] |

### hol_tv

| config | read MB/s | read MB | stall s | stalls | startup p50 s | fast share | peak held MiB | waste % | slow drops |
|---|---|---|---|---|---|---|---|---|---|
| 0.7.0 | 8.22 [7.65-8.80] | 979 [911-1047] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.25 [1.00-1.57] | 0.00 [0.00-0.00] | 32 [32-32] | 2.1 [1.9-2.4] | 0 [0-0] |
| 629cdd9 fast seeders | 10.33 [8.87-11.61] | 1229 [1055-1382] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.25 [1.00-1.57] | 0.31 [0.07-0.45] | 32 [32-32] | 2.2 [2.0-2.4] | 19 [16-19] |
| final (burst on) | 12.83 [10.32-14.55] | 1527 [1229-1732] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.31 [1.00-1.71] | 0.24 [0.07-0.33] | 128 [128-128] | 1.4 [1.1-1.7] | 19 [17-19] |
| final, burst off | 10.79 [9.92-11.87] | 1284 [1181-1412] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.31 [1.00-1.71] | 0.30 [0.07-0.42] | 32 [32-32] | 2.0 [1.6-2.2] | 18 [16-19] |

### uniform_slow_capped

| config | read MB/s | read MB | stall s | stalls | startup p50 s | fast share | peak held MiB | waste % | slow drops |
|---|---|---|---|---|---|---|---|---|---|
| 0.7.0 | 7.74 [7.41-7.96] | 689 [660-709] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.51 [1.17-2.15] | NA | 64 [64-64] | 1.9 [1.6-2.1] | 0 [0-0] |
| 629cdd9 fast seeders | 8.11 [7.72-8.48] | 721 [687-754] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.51 [1.17-2.15] | NA | 64 [64-64] | 1.9 [1.5-2.2] | 4 [0-9] |
| final (burst on) | 7.99 [6.72-8.43] | 711 [598-750] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.47 [1.17-2.04] | NA | 239 [195-244] | 1.9 [1.6-2.1] | 4 [0-8] |
| final, burst off | 8.08 [7.30-8.48] | 719 [649-755] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.47 [1.17-2.04] | NA | 64 [64-64] | 1.9 [1.6-2.1] | 4 [0-9] |

### seq_download

| config | read MB/s | read MB | stall s | stalls | startup p50 s | fast share | peak held MiB | waste % | slow drops |
|---|---|---|---|---|---|---|---|---|---|
| 0.7.0 | 24.40 [18.39-33.36] | 1440 [1085-1968] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 0.96 [0.47-1.46] | 0.77 [0.68-0.86] | 64 [64-64] | 0.7 [0.5-1.1] | 0 [0-0] |
| 629cdd9 fast seeders | 24.73 [18.55-32.27] | 1459 [1095-1904] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 0.96 [0.47-1.46] | 0.79 [0.69-0.92] | 64 [64-64] | 0.9 [0.5-1.9] | 0 [0-0] |
| final (burst on) | 25.67 [18.58-35.06] | 1515 [1096-2069] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 0.99 [0.56-1.47] | 0.77 [0.69-0.85] | 256 [256-256] | 0.7 [0.4-1.4] | 0 [0-0] |
| final, burst off | 24.96 [18.57-32.54] | 1473 [1096-1920] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 0.99 [0.56-1.47] | 0.79 [0.69-0.93] | 64 [64-64] | 0.7 [0.4-1.6] | 0 [0-0] |

### slow_swarm

| config | read MB/s | read MB | stall s | stalls | startup p50 s | fast share | peak held MiB | waste % | slow drops |
|---|---|---|---|---|---|---|---|---|---|
| 0.7.0 | 2.46 [2.34-2.59] | 440 [419-463] | 3.5 [0.0-9.3] | 10.9 [0.0-36.0] | 3.74 [3.07-4.46] | NA | 64 [64-64] | 1.7 [1.3-2.0] | 0 [0-0] |
| 629cdd9 fast seeders | 2.43 [2.32-2.59] | 435 [415-463] | 4.5 [0.0-11.5] | 16.4 [0.0-47.0] | 3.63 [3.02-4.45] | NA | 64 [64-64] | 1.9 [1.5-2.2] | 0 [0-0] |
| final (burst on) | 2.45 [2.32-2.58] | 438 [415-461] | 4.0 [0.0-11.9] | 12.8 [0.0-34.0] | 3.62 [3.02-4.45] | NA | 87 [80-100] | 1.8 [1.6-2.0] | 0 [0-0] |
| final, burst off | 2.47 [2.33-2.59] | 440 [415-464] | 3.5 [0.0-13.0] | 10.3 [0.0-36.0] | 3.62 [3.02-4.45] | NA | 64 [64-64] | 1.8 [1.6-2.2] | 0 [0-0] |

### seek_storm

| config | seek p50 s | seek p90 s | seek max s | stall s | fast share | peak held MiB | waste % |
|---|---|---|---|---|---|---|---|
| 0.7.0 | 0.14 [0.12-0.17] | 0.17 [0.17-0.17] | 0.18 [0.17-0.21] | 0.0 [0.0-0.0] | NA | 64 [64-64] | 0.5 [0.1-1.3] |
| 629cdd9 fast seeders | 0.14 [0.12-0.17] | 0.17 [0.17-0.17] | 0.18 [0.17-0.21] | 0.0 [0.0-0.0] | NA | 64 [64-64] | 0.5 [0.1-1.3] |
| final (burst on) | 0.13 [0.11-0.16] | 0.17 [0.17-0.18] | 0.19 [0.17-0.21] | 0.0 [0.0-0.0] | NA | 158 [125-195] | 0.4 [0.0-1.1] |
| final, burst off | 0.14 [0.11-0.16] | 0.17 [0.17-0.18] | 0.19 [0.17-0.21] | 0.0 [0.0-0.0] | NA | 64 [64-64] | 0.5 [0.0-1.5] |

### seek_tv_closed

| config | seek p50 s | seek p90 s | seek max s | chain s | stall s | fast share | peak held MiB | waste % |
|---|---|---|---|---|---|---|---|---|
| 0.7.0 | 1.21 [1.12-1.30] | 1.51 [1.37-1.72] | 1.80 [1.50-2.51] | 23.3 [21.4-24.7] | 0.0 [0.0-0.0] | 0.20 [0.14-0.40] | 64 [64-64] | 13.7 [11.9-15.7] |
| 629cdd9 fast seeders | 1.23 [1.03-1.33] | 1.41 [1.13-1.54] | 1.46 [1.13-1.64] | 23.2 [19.9-24.7] | 0.0 [0.0-0.0] | 0.22 [0.14-0.46] | 64 [64-64] | 15.5 [13.5-17.0] |
| final (burst on) | 0.76 [0.69-0.85] | 1.01 [0.92-1.16] | 1.09 [1.00-1.24] | 16.0 [14.8-17.2] | 0.0 [0.0-0.0] | 0.26 [0.19-0.44] | 82 [64-98] | 4.2 [3.5-5.1] |
| final, burst off | 0.76 [0.69-0.83] | 0.99 [0.85-1.16] | 1.08 [1.00-1.24] | 15.9 [14.8-17.2] | 0.0 [0.0-0.0] | 0.26 [0.19-0.43] | 64 [64-64] | 4.2 [3.5-5.1] |

### seek_tv_open

| config | seek p50 s | seek p90 s | seek max s | chain s | stall s | fast share | peak held MiB | waste % |
|---|---|---|---|---|---|---|---|---|
| 0.7.0 | 1.21 [1.12-1.30] | 1.51 [1.37-1.72] | 1.80 [1.50-2.51] | 23.3 [21.4-24.7] | 0.0 [0.0-0.0] | 0.20 [0.14-0.40] | 64 [64-64] | 13.7 [11.9-15.7] |
| 629cdd9 fast seeders | 1.23 [1.03-1.33] | 1.41 [1.13-1.54] | 1.46 [1.13-1.64] | 23.2 [19.9-24.7] | 0.0 [0.0-0.0] | 0.22 [0.14-0.46] | 64 [64-64] | 15.5 [13.5-17.0] |
| final (burst on) | 1.11 [1.00-1.20] | 1.27 [1.08-1.40] | 1.32 [1.11-1.43] | 21.1 [19.6-22.4] | 0.0 [0.0-0.0] | 0.22 [0.14-0.45] | 64 [64-64] | 20.8 [15.2-26.9] |
| final, burst off | 1.11 [1.00-1.20] | 1.27 [1.08-1.40] | 1.32 [1.11-1.43] | 21.1 [19.6-22.4] | 0.0 [0.0-0.0] | 0.22 [0.14-0.45] | 64 [64-64] | 20.8 [15.2-26.9] |

### seek_desktop_closed

| config | seek p50 s | seek p90 s | seek max s | chain s | stall s | fast share | peak held MiB | waste % |
|---|---|---|---|---|---|---|---|---|
| 0.7.0 | 0.72 [0.62-0.80] | 1.05 [0.79-1.54] | 1.77 [1.11-3.47] | 15.1 [12.5-16.5] | 0.0 [0.0-0.0] | 0.24 [0.20-0.36] | 64 [64-64] | 12.9 [10.6-14.3] |
| 629cdd9 fast seeders | 0.72 [0.68-0.78] | 1.10 [0.96-1.23] | 1.22 [1.02-1.43] | 14.7 [13.4-16.2] | 0.0 [0.0-0.0] | 0.28 [0.25-0.39] | 64 [64-64] | 16.0 [14.2-19.4] |
| final (burst on) | 0.57 [0.50-0.63] | 0.69 [0.59-0.87] | 0.97 [0.67-2.34] | 12.0 [10.9-13.0] | 0.0 [0.0-0.0] | 0.32 [0.29-0.44] | 110 [97-125] | 4.3 [3.8-4.9] |
| final, burst off | 0.56 [0.51-0.60] | 0.70 [0.62-0.83] | 0.96 [0.63-2.46] | 12.0 [11.0-13.2] | 0.0 [0.0-0.0] | 0.32 [0.28-0.43] | 64 [64-64] | 4.2 [3.6-4.9] |

### seek_desktop_open

| config | seek p50 s | seek p90 s | seek max s | chain s | stall s | fast share | peak held MiB | waste % |
|---|---|---|---|---|---|---|---|---|
| 0.7.0 | 0.72 [0.62-0.80] | 1.05 [0.79-1.54] | 1.77 [1.11-3.47] | 15.1 [12.5-16.5] | 0.0 [0.0-0.0] | 0.24 [0.20-0.36] | 64 [64-64] | 12.9 [10.6-14.3] |
| 629cdd9 fast seeders | 0.72 [0.68-0.78] | 1.10 [0.96-1.23] | 1.22 [1.02-1.43] | 14.7 [13.4-16.2] | 0.0 [0.0-0.0] | 0.28 [0.25-0.39] | 64 [64-64] | 16.0 [14.2-19.4] |
| final (burst on) | 0.67 [0.60-0.72] | 0.77 [0.66-0.86] | 0.97 [0.71-2.34] | 13.2 [12.2-15.1] | 0.0 [0.0-0.0] | 0.27 [0.25-0.38] | 83 [64-100] | 19.7 [17.6-21.2] |
| final, burst off | 0.63 [0.58-0.71] | 0.75 [0.69-0.86] | 0.97 [0.72-2.46] | 12.9 [11.7-14.3] | 0.0 [0.0-0.0] | 0.28 [0.26-0.41] | 64 [64-64] | 17.5 [15.6-19.4] |


## Tables, seeds 1-15

### hol_connected

| config | read MB/s | read MB | stall s | stalls | startup p50 s | fast share | peak held MiB | waste % | slow drops |
|---|---|---|---|---|---|---|---|---|---|
| 0.7.0 | 18.80 [6.25-27.05] | 545 [175-784] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.01 [0.78-1.25] | 0.48 [0.09-0.65] | 64 [64-64] | 2.7 [1.7-5.8] | 0 [0-0] |
| 629cdd9 fast seeders | 33.76 [28.30-38.75] | 979 [821-1124] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.01 [0.78-1.25] | 0.87 [0.79-0.92] | 64 [64-64] | 1.0 [0.6-1.5] | 0 [0-0] |
| final (burst on) | 52.12 [49.08-54.95] | 1511 [1423-1594] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.02 [0.78-1.36] | 0.64 [0.58-0.70] | 256 [256-256] | 0.4 [0.2-0.5] | 0 [0-0] |
| final, burst off | 37.00 [32.98-39.80] | 1073 [956-1154] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.02 [0.78-1.36] | 0.91 [0.87-0.93] | 64 [64-64] | 0.6 [0.4-0.7] | 0 [0-0] |

### hol_desktop

| config | read MB/s | read MB | stall s | stalls | startup p50 s | fast share | peak held MiB | waste % | slow drops |
|---|---|---|---|---|---|---|---|---|---|
| 0.7.0 | 16.86 [14.55-18.49] | 2512 [2169-2755] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.04 [0.81-1.26] | 0.00 [0.00-0.00] | 64 [64-64] | 1.0 [0.8-1.3] | 0 [0-0] |
| 629cdd9 fast seeders | 24.80 [18.59-30.46] | 3663 [2770-4295] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.04 [0.81-1.26] | 0.78 [0.54-0.93] | 64 [64-64] | 0.8 [0.6-1.3] | 36 [25-51] |
| final (burst on) | 36.24 [30.04-40.90] | 4295 [4295-4295] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.05 [0.81-1.34] | 0.46 [0.31-0.55] | 256 [256-256] | 0.5 [0.4-1.0] | 37 [23-57] |
| final, burst off | 25.24 [20.01-31.12] | 3701 [2982-4295] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.05 [0.81-1.34] | 0.74 [0.46-0.91] | 64 [64-64] | 0.8 [0.5-1.3] | 33 [25-44] |

### hol_tv

| config | read MB/s | read MB | stall s | stalls | startup p50 s | fast share | peak held MiB | waste % | slow drops |
|---|---|---|---|---|---|---|---|---|---|
| 0.7.0 | 8.36 [7.65-9.08] | 995 [911-1080] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.24 [0.99-1.63] | 0.00 [0.00-0.00] | 32 [32-32] | 2.1 [1.7-2.4] | 0 [0-0] |
| 629cdd9 fast seeders | 10.29 [8.87-11.61] | 1224 [1055-1382] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.24 [0.99-1.63] | 0.38 [0.07-0.66] | 32 [32-32] | 2.1 [1.6-2.4] | 18 [14-19] |
| final (burst on) | 13.53 [10.15-16.95] | 1610 [1207-2017] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.33 [0.99-2.33] | 0.27 [0.06-0.43] | 128 [128-128] | 1.3 [0.8-1.9] | 18 [14-19] |
| final, burst off | 10.57 [9.47-11.87] | 1258 [1127-1412] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.33 [0.99-2.33] | 0.36 [0.05-0.66] | 32 [32-32] | 1.9 [1.5-2.2] | 17 [14-19] |

### uniform_slow_capped

| config | read MB/s | read MB | stall s | stalls | startup p50 s | fast share | peak held MiB | waste % | slow drops |
|---|---|---|---|---|---|---|---|---|---|
| 0.7.0 | 7.80 [7.41-7.97] | 694 [660-709] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.47 [1.14-2.15] | NA | 64 [64-64] | 1.9 [1.6-2.1] | 0 [0-0] |
| 629cdd9 fast seeders | 8.21 [7.72-8.58] | 731 [687-764] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.47 [1.14-2.15] | NA | 64 [64-64] | 1.8 [1.4-2.2] | 4 [0-9] |
| final (burst on) | 8.07 [6.72-8.54] | 718 [598-760] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.44 [1.12-2.04] | NA | 241 [195-244] | 1.8 [1.5-2.2] | 4 [0-8] |
| final, burst off | 8.17 [7.30-8.56] | 727 [649-762] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.44 [1.12-2.04] | NA | 64 [64-64] | 1.8 [1.5-2.1] | 4 [0-9] |

### seq_download

| config | read MB/s | read MB | stall s | stalls | startup p50 s | fast share | peak held MiB | waste % | slow drops |
|---|---|---|---|---|---|---|---|---|---|
| 0.7.0 | 24.36 [18.18-33.36] | 1438 [1072-1968] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.00 [0.47-1.78] | 0.77 [0.68-0.86] | 64 [64-64] | 0.7 [0.4-1.4] | 0 [0-0] |
| 629cdd9 fast seeders | 24.67 [18.47-33.62] | 1455 [1090-1984] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.00 [0.47-1.78] | 0.79 [0.69-0.92] | 64 [64-64] | 0.9 [0.5-1.9] | 0 [0-0] |
| final (burst on) | 25.86 [18.58-35.62] | 1526 [1096-2102] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.00 [0.56-1.78] | 0.77 [0.69-0.85] | 256 [256-256] | 0.6 [0.3-1.4] | 0 [0-0] |
| final, burst off | 24.82 [18.55-33.08] | 1464 [1094-1951] | 0.0 [0.0-0.0] | 0.0 [0.0-0.0] | 1.00 [0.56-1.78] | 0.80 [0.69-0.93] | 64 [64-64] | 0.8 [0.4-1.6] | 0 [0-0] |

### slow_swarm

| config | read MB/s | read MB | stall s | stalls | startup p50 s | fast share | peak held MiB | waste % | slow drops |
|---|---|---|---|---|---|---|---|---|---|
| 0.7.0 | 2.46 [2.34-2.59] | 441 [419-463] | 3.0 [0.0-9.3] | 9.9 [0.0-36.0] | 3.71 [3.07-4.47] | NA | 64 [64-64] | 1.7 [1.3-2.0] | 0 [0-0] |
| 629cdd9 fast seeders | 2.44 [2.31-2.59] | 436 [411-463] | 4.4 [0.0-11.5] | 14.9 [0.0-47.0] | 3.65 [3.02-4.59] | NA | 64 [64-64] | 1.8 [1.5-2.2] | 0 [0-0] |
| final (burst on) | 2.45 [2.31-2.59] | 438 [411-464] | 4.3 [0.0-11.9] | 12.9 [0.0-34.0] | 3.58 [3.02-4.59] | NA | 88 [80-100] | 1.7 [1.1-2.0] | 0 [0-0] |
| final, burst off | 2.46 [2.31-2.59] | 440 [411-464] | 4.1 [0.0-13.0] | 12.2 [0.0-42.0] | 3.58 [3.02-4.59] | NA | 64 [64-64] | 1.8 [1.2-2.2] | 0 [0-0] |

### seek_storm

| config | seek p50 s | seek p90 s | seek max s | stall s | fast share | peak held MiB | waste % |
|---|---|---|---|---|---|---|---|
| 0.7.0 | 0.13 [0.12-0.17] | 0.17 [0.17-0.17] | 0.19 [0.17-0.21] | 0.0 [0.0-0.0] | NA | 64 [64-64] | 0.6 [0.1-1.3] |
| 629cdd9 fast seeders | 0.13 [0.12-0.17] | 0.17 [0.17-0.17] | 0.19 [0.17-0.22] | 0.0 [0.0-0.0] | NA | 64 [64-64] | 0.6 [0.1-1.3] |
| final (burst on) | 0.13 [0.11-0.16] | 0.17 [0.17-0.18] | 0.19 [0.17-0.23] | 0.0 [0.0-0.0] | NA | 167 [125-256] | 0.5 [0.0-1.3] |
| final, burst off | 0.13 [0.11-0.16] | 0.17 [0.17-0.18] | 0.19 [0.17-0.22] | 0.0 [0.0-0.0] | NA | 64 [64-64] | 0.6 [0.0-1.5] |

### seek_tv_closed

| config | seek p50 s | seek p90 s | seek max s | chain s | stall s | fast share | peak held MiB | waste % |
|---|---|---|---|---|---|---|---|---|
| 0.7.0 | 1.22 [1.12-1.35] | 1.51 [1.37-1.72] | 1.70 [1.44-2.51] | 23.4 [21.4-24.7] | 0.0 [0.0-0.0] | 0.18 [0.14-0.40] | 64 [64-64] | 14.0 [10.9-15.7] |
| 629cdd9 fast seeders | 1.25 [1.03-1.41] | 1.44 [1.13-1.66] | 1.49 [1.13-1.66] | 23.6 [19.9-25.7] | 0.0 [0.0-0.0] | 0.20 [0.14-0.46] | 64 [64-64] | 15.1 [9.1-19.1] |
| final (burst on) | 0.76 [0.69-0.85] | 1.00 [0.91-1.16] | 1.11 [1.00-1.24] | 16.1 [14.8-17.6] | 0.0 [0.0-0.0] | 0.24 [0.19-0.44] | 84 [64-101] | 4.2 [3.5-5.1] |
| final, burst off | 0.77 [0.69-0.89] | 0.99 [0.85-1.18] | 1.11 [0.95-1.40] | 16.1 [14.8-18.4] | 0.0 [0.0-0.0] | 0.24 [0.19-0.43] | 64 [64-64] | 4.2 [3.3-5.1] |

### seek_tv_open

| config | seek p50 s | seek p90 s | seek max s | chain s | stall s | fast share | peak held MiB | waste % |
|---|---|---|---|---|---|---|---|---|
| 0.7.0 | 1.22 [1.12-1.35] | 1.51 [1.37-1.72] | 1.70 [1.44-2.51] | 23.4 [21.4-24.7] | 0.0 [0.0-0.0] | 0.18 [0.14-0.40] | 64 [64-64] | 14.0 [10.9-15.7] |
| 629cdd9 fast seeders | 1.25 [1.03-1.41] | 1.44 [1.13-1.66] | 1.49 [1.13-1.66] | 23.6 [19.9-25.7] | 0.0 [0.0-0.0] | 0.20 [0.14-0.46] | 64 [64-64] | 15.1 [9.1-19.1] |
| final (burst on) | 1.12 [1.00-1.26] | 1.29 [1.08-1.48] | 1.36 [1.11-1.53] | 21.6 [19.6-23.7] | 0.0 [0.0-0.0] | 0.21 [0.14-0.45] | 65 [64-80] | 20.1 [15.1-26.9] |
| final, burst off | 1.12 [1.00-1.26] | 1.30 [1.08-1.48] | 1.36 [1.11-1.53] | 21.6 [19.6-23.7] | 0.0 [0.0-0.0] | 0.21 [0.14-0.45] | 64 [64-64] | 20.3 [15.2-26.9] |

### seek_desktop_closed

| config | seek p50 s | seek p90 s | seek max s | chain s | stall s | fast share | peak held MiB | waste % |
|---|---|---|---|---|---|---|---|---|
| 0.7.0 | 0.71 [0.62-0.80] | 1.02 [0.79-1.54] | 1.58 [0.90-3.47] | 14.9 [12.5-16.5] | 0.0 [0.0-0.0] | 0.24 [0.20-0.36] | 64 [64-64] | 13.0 [10.6-15.0] |
| 629cdd9 fast seeders | 0.72 [0.66-0.79] | 1.07 [0.83-1.23] | 1.22 [0.97-1.51] | 14.7 [13.4-16.2] | 0.0 [0.0-0.0] | 0.28 [0.23-0.39] | 64 [64-64] | 16.1 [14.2-19.4] |
| final (burst on) | 0.57 [0.49-0.63] | 0.72 [0.59-0.88] | 0.96 [0.67-2.34] | 12.0 [10.8-13.0] | 0.0 [0.0-0.0] | 0.32 [0.29-0.44] | 106 [80-125] | 4.3 [3.8-5.0] |
| final, burst off | 0.56 [0.49-0.60] | 0.72 [0.59-0.83] | 0.95 [0.63-2.46] | 12.0 [10.8-13.2] | 0.0 [0.0-0.0] | 0.32 [0.28-0.44] | 64 [64-64] | 4.2 [3.6-4.9] |

### seek_desktop_open

| config | seek p50 s | seek p90 s | seek max s | chain s | stall s | fast share | peak held MiB | waste % |
|---|---|---|---|---|---|---|---|---|
| 0.7.0 | 0.71 [0.62-0.80] | 1.02 [0.79-1.54] | 1.58 [0.90-3.47] | 14.9 [12.5-16.5] | 0.0 [0.0-0.0] | 0.24 [0.20-0.36] | 64 [64-64] | 13.0 [10.6-15.0] |
| 629cdd9 fast seeders | 0.72 [0.66-0.79] | 1.07 [0.83-1.23] | 1.22 [0.97-1.51] | 14.7 [13.4-16.2] | 0.0 [0.0-0.0] | 0.28 [0.23-0.39] | 64 [64-64] | 16.1 [14.2-19.4] |
| final (burst on) | 0.66 [0.56-0.72] | 0.76 [0.66-0.86] | 0.92 [0.69-2.34] | 13.1 [11.3-15.1] | 0.0 [0.0-0.0] | 0.28 [0.23-0.39] | 82 [64-100] | 19.8 [16.6-23.6] |
| final, burst off | 0.63 [0.56-0.71] | 0.75 [0.67-0.86] | 0.91 [0.69-2.46] | 12.8 [11.3-14.3] | 0.0 [0.0-0.0] | 0.29 [0.24-0.41] | 64 [64-64] | 17.8 [15.6-20.7] |

