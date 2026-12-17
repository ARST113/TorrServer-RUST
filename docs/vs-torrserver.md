# seedpipe vs TorrServer

Where seedpipe stands against TorrServer, the server most Android TV users of torrent catalogs (Lampa, NUM, MSX) already run, and what to say about it. The latest runs, on 17 December 2026, measure the 1.2.1 release against TorrServer MatriX.152 on the RT-G2 Android TV box and on a Mac. The 12 December runs of a pre-1.0 build (`34e1450`, ten commits after 0.7.0), the 11 December runs against 0.7.0 and the 2 December runs with the TV app 0.1.0 are kept further down.

**In short:** on the TV box, with both installed as their Android apps, seeks are even or slightly in seedpipe's favour (open ranges 1.32 against 1.45 s at the median, closed 1.50 against 1.62 s), sustained speed is even, and from the magnet to the first 16 MiB the two take the same time (6.1 against 5.4 s, p = 0.51): seedpipe has the file list 1.4 s sooner and then needs 1.3 s longer for the 16 MiB. On the Mac TorrServer still seeks faster with open ranges (0.16 against 0.26 s) while seedpipe starts sooner; closed-range seeks are even. On both machines seedpipe uses a quarter to a third of TorrServer's CPU time and less memory: on the box, counting each side's whole app, 46 MiB against 153 between runs and 115 against 248 MiB at the peak (TorrServe is a 92 MiB client app plus its server). Every absolute time on the box was slower than on 12 December for both servers, so builds cannot be compared across the two days.

## Latest: 17 December 2026, seedpipe 1.2.1

### Setup

The machines, torrent, clients and method are those of 11 December ([below](#older-11-and-12-december-2026-before-the-open-range-seek-fix)), with two servers:

| | Mac | RT-G2 TV box |
|---|---|---|
| seedpipe | The 1.2.1 release binary (`macos-universal`, `2c458d3`), `--cache 64MiB`, desktop defaults | The 1.2.1 release TV app (`seedpipe-tv-1.2.1.apk`, installed fresh), memory cache set to 64 MiB, cache growth at its default (up to 128 MiB) |
| TorrServer | MatriX.152 darwin-arm64, 64 MiB RAM cache, no disk cache | MatriX.152 installed by the TorrServe app (MatriX.145.Client, installed fresh), 64 MiB RAM cache, RAM only, retrackers off so both get the same magnet |
| Torrent | The Ubuntu 26.04.1 ISO, the Ubuntu tracker only, plus DHT (not the 32 extra trackers of 11 and 12 December) | The same, as before |
| Runs | After one discarded warm-up, 9 runs per server of each seek mode: 18 per server, 8 seeks each, with the sustained read in every run | After one discarded warm-up, 6 open-range and 3 closed-range runs per server with 16 seeks each, then 3 sustained runs per server with 8 closed seeks |
| Window | 17 Dec, closed ranges 15:37 to 15:47 CET, open ranges 15:48 to 15:59 | 17 Dec 17:08 to 17:33 CET; 2.4 GHz Wi-Fi (2442 MHz, RSSI −38 dBm, link 206–286 Mbps at the five checks); the box awake at every 45 s check, its home screen in front |

Both servers stayed up for the whole series and the torrent was removed between runs, so "between runs" memory is what a server holds after it has streamed, not after a fresh start. No run had errors, and nothing played on the TV. The p values are two-sided Mann-Whitney tests, exact permutation tests where there are three to six runs a side.

### RT-G2 TV box

Seeks, seconds per 4 MiB seek (96 open-range and 48 closed-range seeks per server):

| | seedpipe 1.2.1 | TorrServer |
|---|---|---|
| Open range, median / 90th percentile / worst | **1.32** / **1.71** / 3.64 | 1.45 / 1.87 / **2.71** |
| Open range, each run's median | 1.14–1.57 | 1.31–1.70 |
| Closed range, median / 90th percentile / worst | **1.50** / 2.42 / 3.78 | 1.62 / **2.13** / **2.52** |
| Closed range, each run's median | 1.09–2.00 | 1.49–1.70 |

- Open ranges: seedpipe is a little faster over all seeks (p = 0.006), not shown over each run's median (p = 0.07). Closed ranges: no difference (p = 0.62 and 0.8). TorrServer keeps the shorter worst case in both modes.

Start, sustained speed and resources (medians, min–max in brackets):

| | seedpipe 1.2.1 | TorrServer |
|---|---|---|
| Magnet to file list (12 runs) | **0.65 s** (0.47–2.66) | 2.04 s (1.34–2.32) |
| First 16 MiB, from the file list (12 runs) | 4.88 s (3.13–6.01) | **3.54 s** (2.83–6.83) |
| Magnet to the first 16 MiB, the two together | 6.06 s (3.65–6.61) | 5.40 s (4.28–9.14) |
| Sustained download (3 runs) | **8.1 MiB/s** (8.0–8.2) | 7.8 MiB/s (7.5–8.0) |
| CPU time per sustained run (3 runs) | **34 s** (34–36) | 101 s (98–104) |
| CPU time per seek-only run (9 runs) | **16 s** | 60 s |
| Memory between runs (PSS, 12 runs) | **46 MiB** (45–49) | 60 MiB (51–65) |
| Memory while streaming, peak, seek-only runs (PSS) | **112 MiB** | 141 MiB |
| Memory while streaming, peak, sustained runs (PSS) | **126 MiB** (115–150) | 162 MiB (148–166) |
| Whole app between runs (PSS, 8 extra runs) | **46 MiB** (46–47) | 153 MiB (143–161): client 92 + server 61 |
| Whole app while streaming, peak (PSS, 4 extra runs each) | **115 MiB** (113–120) | 248 MiB (227–252): client 93 + server 156 |

- **Start.** seedpipe has the file list sooner (p = 7e-4) and then takes longer over the first 16 MiB (p = 0.02), and the two cancel: from the magnet to 16 MiB delivered there is no difference (p = 0.51). The read starts the moment the file list is known, so seedpipe begins it about 1.4 s earlier in the swarm's life, with fewer peers connected. Neither row alone says who starts a film sooner.
- Sustained speed: no difference that three runs a side can show (p = 0.1). Both were slower than on 12 December (11.4 and 10.3 MiB/s) on the same Wi-Fi link.
- CPU: about a quarter of TorrServer's in the seek-only runs (p = 4e-4) and a third in the sustained ones.
- Memory: lower between runs (p = 4e-5) and at the peak (p = 4e-4). seedpipe's figure is its one app process, engine and UI together. TorrServer's in the rows above is the server process alone; on a TV the TorrServe client app runs beside it and starts it. Eight more open-range seek runs (17:50 to 17:58, four per server) sampled all three processes every few seconds: the client app held 92–93 MiB PSS throughout, so what TorrServe takes on the box is about 153 MiB between runs and 248 MiB at the peak, against 46 and 115 MiB for seedpipe. Rows: `bench/history/20261217-rtg2-v1.2.1-app-memory.jsonl`.

Raw results: [`bench/history/20261217-rtg2-v1.2.1-app-seek-open.jsonl`](../bench/history/20261217-rtg2-v1.2.1-app-seek-open.jsonl), [`-app-seek-closed.jsonl`](../bench/history/20261217-rtg2-v1.2.1-app-seek-closed.jsonl) and [`-app-sustained.jsonl`](../bench/history/20261217-rtg2-v1.2.1-app-sustained.jsonl).

**An earlier series the same day (14:49 to 15:15)** ran the 1.2.1 command-line build (`--profile tv --cache 64MiB`) against a TorrServer that had run under Termux for 13 days with retrackers on, while the box was asleep with its screen off. It gave the same picture: open-range seeks 1.29 against 1.40 s (p = 0.12), closed 1.47 against 1.50 s, file list 0.89 against 2.20 s, first 16 MiB 4.46 against 3.32 s, magnet to 16 MiB 5.3 against 5.5 s (p = 0.62), sustained 8.4 against 7.5 MiB/s. The memory figures differ: the command-line build rested at 12 MiB PSS and peaked at 82, and that long-running TorrServer held 168–211 MiB between runs. Rows: `bench/history/20261217-rtg2-v1.2.1-cli-*.jsonl`.

### Mac

Medians of 18 runs per server (min–max in brackets); seeks pooled over the 9 runs of a mode, 72 per server.

| | seedpipe 1.2.1 | TorrServer |
|---|---|---|
| Magnet to file list | **0.96 s** | 1.48 s |
| First 16 MiB | **0.66 s** (0.29–1.52) | 1.14 s (0.48–2.02) |
| Seek, open range, median / 90th percentile / worst | 0.26 / 0.48 / **0.67 s** | **0.16** / **0.44** / 1.27 s |
| Seek, closed range, median / 90th percentile / worst | **0.15** / **0.33** / **1.13 s** | 0.18 / 0.68 / 1.20 s |
| Sustained download | 32.7 MiB/s (28.6–77.2) | **44.9 MiB/s** (28.4–61.6) |
| CPU time per run | **5.2 s** | 14.2 s |
| Memory between runs (footprint) | **20 MiB** (17–24) | 71 MiB (62–137) |
| Memory while streaming, peak (footprint) | **99 MiB** (85–159) | 135 MiB (129–214) |

- Seeks: TorrServer is faster with open ranges (p = 1e-4 over all seeks, 0.052 over each run's median), as on 12 December; with closed ranges the two are even (p = 0.71).
- Start: seedpipe delivers the first 16 MiB sooner (p = 0.003), the opposite of the box. Magnet to file list does not differ (p = 0.13).
- Sustained: TorrServer's median is higher, not shown to be real (p = 0.06); in the open-range runs seedpipe sat near 30 MiB/s while TorrServer ranged from 31 to 62.
- CPU about a third of TorrServer's (p = 3e-7); peak memory lower (p = 2e-4), with the cache burst visible in the 159 MiB worst run.
- **A busy link.** A first open-range series (15:19 to 15:37) is not in the table: until about 15:32 something else used the uplink, and both servers sustained only 5–13 MiB/s. In those runs seedpipe's open-range seeks were clearly slower than TorrServer's (each run's median 2.4–3.1 s against 0.9–2.0 s), and both were back to the figures above once the link cleared. On a link that is the bottleneck, the desktop profile's read-ahead after an open-range seek seems to compete with the bytes the player waits for; the read-ahead gate that fixed this on the TV is off on desktop. The rows are kept as `-open-busy-link.jsonl`.

Raw results: [`bench/history/20261217-macos-v1.2.1-vs-torrserver-open.jsonl`](../bench/history/20261217-macos-v1.2.1-vs-torrserver-open.jsonl), [`-closed.jsonl`](../bench/history/20261217-macos-v1.2.1-vs-torrserver-closed.jsonl) and [`-open-busy-link.jsonl`](../bench/history/20261217-macos-v1.2.1-vs-torrserver-open-busy-link.jsonl).

### Caveats

- **One swarm, one afternoon.** One public swarm, a few runs, and seeks within a run are not independent.
- **No older build beside it.** These runs have no earlier seedpipe build taking turns with 1.2.1, so they say where 1.2.1 stands against TorrServer today, not what changed since 12 December: that afternoon's swarm gave both servers faster seeks and speeds on the box.
- **The first 16 MiB are more than a player needs to start**, and at this link's 8 MiB/s they cannot arrive in under 2 s; the row measures the first seconds of download, not time to the first frame.
- **MiB downloaded per seek** was not recorded this time.

## Older: 12 December 2026, the open-range seek fix

### Setup

The same machines, torrent, clients and method as on 11 December ([below](#older-11-and-12-december-2026-before-the-open-range-seek-fix)), with three servers:

| | Mac | RT-G2 TV box |
|---|---|---|
| new | Release build of `34e1450`, `--cache 64MiB`, desktop defaults (read-ahead gate off) | armv7 command-line build of `34e1450`, `--profile tv --cache 64MiB` (read-ahead gate on) |
| previous | Release build of `f3f73fd` (the code of `9732639` plus documentation), same flags | armv7 command-line build of `9732639`, same flags |
| TorrServer | MatriX.152, 64 MiB RAM cache, no disk cache | The Termux install, 64 MiB RAM cache, RAM only |
| Runs | 9 rounds of each seek mode after one discarded warm-up: 18 runs per server, 8 seeks each, with the sustained read in every run | 6 open-range and 3 closed-range runs per server with 16 seeks each, then 3 sustained runs per server with 8 closed seeks |
| Window | 12 Dec 14:52 to 15:27 CET | 12 Dec 15:30 to 16:12 CET; 2.4 GHz Wi-Fi (2442 MHz, RSSI −38/−39 dBm, link 270–286 Mbps before and after every run) |

New in these runs: the MiB downloaded during each seek, from `seedpipe_downloaded_bytes_total` for seedpipe and `bytes_read_useful_data` for TorrServer, so the two only compare roughly. No run had errors; the TV played nothing during the TV runs.

### RT-G2 TV box

Seeks, seconds per 4 MiB seek (96 open-range and 48 closed-range seeks per server):

| | new | previous | TorrServer |
|---|---|---|---|
| Open range, median / 90th percentile / worst | **0.98** / 1.74 / 3.54 | 1.68 / 2.43 / 4.46 | 1.22 / **1.62** / **1.89** |
| Open range, each run's median | 0.80–1.50 | 1.30–1.92 | 0.75–1.45 |
| Closed range, median / 90th percentile / worst | **1.07** / 2.05 / 2.80 | 1.31 / 1.92 / 2.56 | 1.21 / **1.65** / **1.91** |
| MiB downloaded during an open-range seek, median | **9.2** | 20.8 | 16.1 |
| MiB downloaded during a closed-range seek, median | **4.2** | **4.2** | 16.2 |

- Open ranges: new against previous p = 5e-14 over all seeks, p = 0.01 over each run's median (Mann-Whitney): 42% faster at the median. New against TorrServer p = 0.094 over all seeks and 0.52 per run, so the two are now even; TorrServer keeps a tighter tail. On 11 December TorrServer was 35% quicker than the previous build here (1.28 against 1.95 s).
- Closed ranges: no pair differs (p > 0.3 over all seeks and per run).
- What changed: after an open-range seek the TV profile now fetches only the first 4 MiB past the new position and widens the read-ahead as the player reads on, so the read-ahead no longer competes with the bytes the player waits for. The download per seek fell from 21 to 9 MiB.

Start and sustained (3 sustained runs per server; medians, min–max in brackets):

| | new | previous | TorrServer |
|---|---|---|---|
| Sustained download | **11.4 MiB/s** (9.0–11.6) | 10.6 MiB/s (9.7–11.2) | 10.3 MiB/s (7.3–11.6) |
| CPU time per sustained run | **22 s** | 24 s | 87 s |
| Memory at rest (PSS) | **13.0 MiB** | 13.5 MiB | 128 MiB |
| Memory while streaming, peak (PSS) | **86 MiB** (82–87) | 100 MiB (98–109) | 167 MiB |

- Sustained speed: no difference (new against previous p = 0.51, against TorrServer p = 0.83); all three are near the 2.4 GHz Wi-Fi limit.
- Peak memory: lower than both in every run (3 runs against 3 cannot show significance: exact p = 0.1, the smallest such a test can give), and back near 0.7.0's 81 MiB from 11 December. The previous build peaked at 114 MiB on 11 December.
- **Magnet to file list on the box was the listen port, not the build.** In these runs the new build took longer from magnet to file list (median 4.7 s over 12 runs, against 0.48 s for the previous build, p = 3e-4; TorrServer 2.9 s). The code changes between the two builds run only after metadata arrives, so a follow-up A/B on the same box (72 runs, 16:22–16:58) swapped the two builds' BitTorrent listen ports. Cold, each build on each port: previous 1.20 s against new 0.70 s (p = 0.62). With both daemons running side by side as above, the slower one was whichever listened on the port that drew more inbound connections at the time (port p = 2e-4, build p = 0.70), and that port was not the same one as at 15:30. Over all 72 runs: previous 1.05 s, new 0.80 s (p = 0.45); first 16 MiB 2.56 against 2.73 s (p = 0.83). Raw rows: `bench/history/20261212-rtg2-metadata-ab.jsonl`. The seek timings start after the first 16 MiB and are not affected.

Raw results: [`bench/history/20261212-rtg2-head-seek-open.jsonl`](../bench/history/20261212-rtg2-head-seek-open.jsonl), [`-head-seek-closed.jsonl`](../bench/history/20261212-rtg2-head-seek-closed.jsonl) and [`-head-sustained.jsonl`](../bench/history/20261212-rtg2-head-sustained.jsonl); the `build` field names the commit.

### Mac

Medians of 18 runs per server (min–max in brackets); seeks pooled over the 9 runs of a mode.

| | new | previous | TorrServer |
|---|---|---|---|
| Magnet to file list | 0.73 s | **0.69 s** | 1.13 s |
| First 16 MiB | **1.06 s** | 1.39 s | 1.80 s |
| Seek, open range, median / 90th percentile | 0.19 / 0.51 s | 0.20 / 0.76 s | **0.12 / 0.36 s** |
| MiB downloaded during an open-range seek, median | 12.4 | 12.6 | **9.2** |
| Seek, closed range, median / 90th percentile | 0.21 / 0.86 s | **0.15 / 0.68 s** | 0.20 / 1.08 s |
| MiB downloaded during a closed-range seek, median | **4.2** | **4.2** | 12.7 |
| Sustained download | 42.6 MiB/s (22.0–56.1) | **48.5 MiB/s** (21.3–71.1) | 38.8 MiB/s (25.5–57.0) |
| CPU time per run | 4.8 s | **4.2 s** | 19.5 s |
| Memory at rest | **18 MiB** | 33 MiB | 76 MiB |
| Memory while streaming, peak | **84 MiB** (80–174) | 178 MiB (85–257) | 140 MiB (127–204) |

- Seeks, new against previous: no difference with open ranges (p = 0.72 over all seeks, 1.0 per run); with closed ranges the new build's median is higher on paper (p = 0.09 over all seeks, 0.63 per run), not shown to be real. The read-ahead gate is off on desktop, so an open-range seek still downloads about 12 MiB: in the simulator the gate made a player that reads on after a seek fill its buffer 11–17% later on the desktop swarm.
- Seeks, new against TorrServer: TorrServer is faster with open ranges (p = 3e-4 over all seeks, 0.057 per run); with closed ranges the two are even (p = 0.81).
- Sustained: no pair differs (new against previous p = 0.13, against TorrServer p = 0.46). On 11 December TorrServer sustained 52.3 MiB/s against 37.7 for the previous build; on the Mac the swarm moves these numbers more than the servers do.
- Memory: the stricter cache burst halves the peak (84 against 178 MiB, p = 7e-6), now below TorrServer's (p = 5e-6). It still grows for a long sequential read, as the 174 MiB worst run shows.
- CPU: about a quarter of TorrServer's (p = 3e-7).

Raw results: [`bench/history/20261212-macos-vs-torrserver-closed.jsonl`](../bench/history/20261212-macos-vs-torrserver-closed.jsonl) and [`-open.jsonl`](../bench/history/20261212-macos-vs-torrserver-open.jsonl); `sp_url` tells the two seedpipe builds apart (port 17394 new, 17390 previous).

### Simulator

In the scheduler simulator (seeds 1–15, the platform's cache burst, `f3f73fd` against `34e1450`) the TV open-range seek fell from 1120 to 785 ms at the median (1272 to 882 ms with the box's Wi-Fi modelled) and the download of a 4 MiB seek run from 262 to 156 MiB; closed-range, desktop and chunked-client seeks did not move. The burst's peak cap fell from 167 to 73 MiB on `seek_storm`, 241 to 107 MiB on `uniform_slow_capped` and 88 to 67 MiB on `slow_swarm`, with the fast-seeder scenarios within 0.1%. The box confirmed the direction and more: −42% at the median against the sim's −30%.

### Caveats

- **One swarm, one afternoon.** The same caveats as on 11 December below apply: one public swarm, a few runs, seeks within a run are not independent.
- **Mixed days.** The 0.7.0 numbers quoted here and in the README come from the 11 December runs; the new build, the previous build and TorrServer ran together on 12 December.
- **Not the TV app.** The TV box runs used the command-line build with `--profile tv`, which has the TV app's scheduler settings but not its UI, nor the cache-burst allowance the app takes from Android.
- **Mac build check.** Building the second worktree into the same target directory first gave a byte-identical binary (cargo judged the sources already built); the new build was rebuilt in an empty target directory and checked to differ before the runs.

## Older: 11 and 12 December 2026, before the open-range seek fix

"New" in this section is the build at commit `9732639` (fast seeders, 95% read-ahead, cache burst and the first seek fixes), called "previous" above.

### Setup

| | Mac | RT-G2 TV box |
|---|---|---|
| Machine | Apple M4, 16 GiB, macOS | RT-G2: Android 14, 4 ARMv8 cores with a 32-bit (armeabi-v7a) userspace, 3.3 GiB RAM; Wi-Fi on 2.4 GHz (2442 MHz, RSSI −38/−39 dBm, link 216–229 Mbps before and after every run) |
| new | Release build of `9732639`, `seedpipe serve --cache 64MiB` (cache burst on by default) | armv7 command-line build of `9732639`, `seedpipe serve --profile tv --cache 64MiB` |
| 0.7.0 | Homebrew 0.7.0, `--cache 64MiB` | armv7 command-line build of 0.7.0, same flags |
| TorrServer | MatriX.152 darwin-arm64, 64 MiB RAM cache | The Termux install from 2 December (version not re-checked), 64 MiB RAM cache, RAM only |
| Torrent | Ubuntu 26.04.1 desktop ISO (6.04 GiB, 256 KiB pieces), the same magnet for all: the Ubuntu tracker plus 32 public trackers | The same ISO, the Ubuntu tracker only, plus DHT |
| Client | `curl` on loopback | `curl` on the box itself, over `adb shell` |
| Window | 11 Dec 23:46 to 12 Dec 00:17 CET | 12 Dec 00:26 to 01:29 CET |

Method, per run, one server downloading at a time: remove the torrent from every server; record idle memory; add the magnet and time until the file list is known; read the first 16 MiB (about 10 s of 1080p video); seek with fresh 4 MiB requests at fixed points of the file; on the sustained runs, read 256 MiB from 20%; remove the torrent. Every run starts cold, and the servers take turns in a rotating order so a drifting swarm affects all of them alike.

Seeks were measured two ways:

- **Open range** (`Range: bytes=N-`, read 4 MiB, then hang up). This is what VLC, MX Player, Just Player and ExoPlayer-based players send. The time is wall-clock time until 4 MiB have arrived.
- **Closed range** (`Range: bytes=N-(N+4 MiB−1)`), as some clients and earlier benches send. The server knows where the request ends.

Runs: on the Mac, 6 rounds of each seek mode, 36 runs with 8 seeks each, plus the sustained read in every run. On the TV box, 6 open-range runs and 3 closed-range runs per server with 16 seeks each, then 3 sustained runs per server with 8 closed seeks. CPU time comes from `ps` on the Mac and `/proc/<pid>/stat` on the box; memory is the physical footprint (what Activity Monitor shows) on the Mac and PSS from `dumpsys meminfo` on the box.

### Mac

Medians of 12 runs per server (min–max in brackets); seeks pooled over all runs of a mode.

| | new | 0.7.0 | TorrServer |
|---|---|---|---|
| Magnet to file list | **0.42 s** | 2.66 s | 1.65 s |
| First 16 MiB | 0.96 s | 0.94 s | 1.06 s |
| Seek, open range, median / 90th percentile | 0.19 / 0.63 s | 0.54 / 1.26 s | **0.11 / 0.35 s** |
| Seek, closed range, median / 90th percentile | 0.16 / 0.54 s | 0.24 / 0.97 s | **0.10 / 0.29 s** |
| Sustained download | 37.7 MiB/s (22.2–62.8) | 15.2 MiB/s (6.9–27.6) | **52.3 MiB/s** (40.5–72.9) |
| CPU time per run | **4.2 s** | 7.5 s | 12.0 s |
| Memory at rest | 37 MiB | **24 MiB** | 60 MiB |
| Memory while streaming, peak | 156 MiB (97–225) | **88 MiB** | 128 MiB |

- New against 0.7.0: sustained p = 6e-5, seeks p = 3e-6 over all seeks, p = 0.03 over each run's median seek (Mann-Whitney). New against TorrServer: sustained p = 0.012, so TorrServer's sustained lead is real; seeks p = 2e-5 over all seeks but p = 0.07 over each run's median seek, so its seek lead is likely but not shown beyond doubt (seeks within one run share the same peers and are not independent).
- The new build's higher peak memory is most likely the cache burst at work (no build without it ran on the Mac): with `--cache 64MiB` the cache may grow to 256 MiB in all while a stream downloads flat out (half of the memory free beyond 1 GiB at most), and it shrinks back about 10 s later. Peak footprint was 130 MiB in the closed-range runs and 174 MiB in the open-range runs. `--cache-burst off` turns the burst off.
- First 16 MiB and the start of playback: no difference that the runs can show (p ≥ 0.6).
- The CPU load while busy is higher for the new build (42% of one core against 28% for 0.7.0) because it moves the same bytes in less time; per run it uses less CPU time. TorrServer ran at 129%.

Raw results: [`bench/history/20261211-macos-vs-torrserver-closed.jsonl`](../bench/history/20261211-macos-vs-torrserver-closed.jsonl) and [`-open.jsonl`](../bench/history/20261211-macos-vs-torrserver-open.jsonl).

### RT-G2 TV box

Seeks (seconds per 4 MiB seek; 96 open-range and 48 closed-range seeks per server):

| | new | 0.7.0 | TorrServer |
|---|---|---|---|
| Open range, median / 90th percentile / worst | 1.95 / 2.66 / 4.10 | 2.48 / 4.45 / 7.47 | **1.28 / 1.87 / 2.32** |
| Closed range, median / 90th percentile / worst | **1.18** / 1.87 / 2.54 | 2.44 / 5.96 / 9.36 | 1.30 / **1.79** / 5.24 |
| MiB downloaded during an open-range seek | 21.3 | 22.5 | 15.7 |
| MiB downloaded during a closed-range seek | **4.3** | 21.5 | 16.1 |

- Open ranges: new against 0.7.0 p = 5e-7 over all seeks (p = 0.01 over each run's median), new against TorrServer p = 9e-16 (p = 0.005 per run). TorrServer is about 35% quicker here, and this is the case real players hit.
- Closed ranges: new against TorrServer p = 0.31, so even; new against 0.7.0 p = 2e-13 over all seeks (with 3 runs per server a per-run comparison cannot reach p < 0.05, but every new run's median seek was below every 0.7.0 run's).
- Why: with a closed range the new build fetches just the range. With an open range it does not know where the player will stop, and its read-ahead competes with the piece the player waits for, about as in 0.7.0. Closing that gap was the next step: see the 12 December runs above.

Start and sustained:

| | new | 0.7.0 | TorrServer |
|---|---|---|---|
| Magnet to file list (12 runs) | 1.77 s | **1.07 s** | 3.83 s |
| First 16 MiB (12 runs) | 2.74 s | 3.10 s | **2.42 s** |
| Sustained download (3 runs) | **11.0 MiB/s** (10.3–11.5) | 7.6 MiB/s (7.0–9.0) | 10.4 MiB/s (10.4–10.9) |
| CPU time per sustained run | **24 s** | 28 s | 72 s |
| CPU load while streaming | 64% of one core | **47%** | 171% |
| Memory at rest (PSS) | 14 MiB | **13 MiB** | 153 MiB |
| Memory while streaming, peak (PSS) | 114 MiB (87–144) | **81 MiB** | 162 MiB |

- Sustained speed is limited by the box's 2.4 GHz Wi-Fi: no run of any server on 2.4 GHz that day passed 11.6 MiB/s, so the new build's lead over TorrServer (11.0 against 10.4, p = 0.66) is within that limit and 3 runs' noise, and the two count as even. Against 0.7.0 it is +44%; all three new runs were faster than all three 0.7.0 runs, though 3 runs each cannot reach p < 0.05.
- The first 16 MiB and the file list differ within tracker and DHT noise (first 16 MiB, new against TorrServer p = 0.17).
- A build of commit `629cdd9` (fast seeders alone) sustained 9.1 MiB/s with a peak of 83 MiB, like 0.7.0. The extra peak memory of the new build comes from the later commits, most likely the cache burst (its peak varies from run to run with the memory the box has free), which a TV with less free memory would not start.
- These are the command-line builds, not the TV app: the at-rest figures exclude the app's UI (the 0.1.0 TV app measured 43 MiB PSS at rest on 2 December).

Raw results: [`bench/history/20261211-rtg2-final-seek-open.jsonl`](../bench/history/20261211-rtg2-final-seek-open.jsonl), [`-final-seek-closed.jsonl`](../bench/history/20261211-rtg2-final-seek-closed.jsonl) and [`-final-sustained.jsonl`](../bench/history/20261211-rtg2-final-sustained.jsonl). Earlier runs the same day: 0.1.0 against 0.7.0 against TorrServer, which showed no regression from 0.1.0 to 0.7.0 ([`20261211-rtg2-v0.1.0-v0.7.0-vs-torrserver.jsonl`](../bench/history/20261211-rtg2-v0.1.0-v0.7.0-vs-torrserver.jsonl)), and the seek-fix runs and breakdowns (`20261211-rtg2-seekfix-*.jsonl`, `20261211-rtg2-seek-breakdown-*.jsonl`).

### Simulator

The scheduler simulator ran the same before/after comparison without network: 11 scenarios, seeds 1–15, for 0.7.0, `629cdd9` and the new build with the cache burst on and off. Read rates rose on the capped-swarm scenarios (for example `hol_tv` 8.2 to 12.8 MB/s, `hol_desktop` 16.9 to 35.7 MB/s), closed-range seeks fell by about 37% on the TV scenario and open-range seeks by about 8%. It also shows what did not improve: stall time on `slow_swarm`, burst memory held with no gain on `seek_storm` and `uniform_slow_capped`, and more wasted download with open-range seeks. The simulator models peers, not real swarms; the real runs above decide. Details: [`bench/history/20261211-sim-before-after.md`](../bench/history/20261211-sim-before-after.md).

### Caveats

- **One swarm, one evening.** Every number comes from the public Ubuntu swarm in a single time window per machine. The swarm was fast that night: on the Mac seedpipe connected to 33–80 peers and TorrServer to 9–20. Another torrent, or the same one at another hour, can rank the servers differently.
- **Wi-Fi band.** On 5 December the box moved from 5 GHz (about 1200 Mbps) to 2.4 GHz (about 286 Mbps), and it stayed there for these runs. Every server tops out near 12 MiB/s on 2.4 GHz, so the TV numbers above cannot be compared with the 2 December runs below, which reached 25 MiB/s.
- **Another client on the box.** A Termux transmission-daemon on the box uploads about 1 MB/s and used 8–23 CPU-seconds per sustained run. It ran through every run of every server, so it affects all of them, but it takes part of the Wi-Fi and the CPU.
- **TV playback.** A logger checked every 30 s whether the TV was playing anything; it played nothing during the TV runs, so no run overlaps playback.
- **Run order on the Mac.** A counting bug in the first attempt's open-range check made some runs fail; all of that attempt's open-range runs were discarded and rerun, so open rounds 0–2 ran after closed rounds 0–2 instead of between them.
- **Small samples.** 3 sustained runs per server on the TV box and 6 per seek mode on the Mac. Differences given with a p-value above 0.05 are not shown to be real. Seek p-values over all seeks treat each seek as independent, which overstates certainty; the per-run p-values given next to them are the cautious ones.
- **Simulator against real swarms.** The simulator's percentages did not match the box's (open-range seeks against 0.7.0: −8% to −13% in the sim, −21% on the box; closed-range seeks: about −37% to −40% in the sim, −52% on the box), and it has no model of TorrServer, against which the box's open-range seeks stayed 50% slower. Treat simulator numbers as direction, not as promises.

## Older: 2 December 2026, TV app 0.1.0 on the RT-G2

Measured with the TV app 0.1.0 against TorrServer MatriX.152 on the same box, while it was still on 5 GHz Wi-Fi, so these speeds cannot be compared with the 11 December runs above. The CPU and at-rest memory gaps still hold. The others did not repeat on 11 December: the first 16 MiB came about even instead of twice as fast, the 1.8× sustained lead shrank to about even on 2.4 GHz Wi-Fi, and with open ranges TorrServer now seeks faster. These seeks used closed ranges.

As written then: on the same box, with the same torrent and the same 64 MiB RAM cache, seedpipe started streams about twice as fast, sustained about 1.8× the download rate on a quarter of the CPU, used about a third of the memory at rest, and gave memory back after a stream ended. TorrServer seeked about as fast, with a slightly better worst case, and has far more features and a large, active community.

### Setup

| | |
|---|---|
| Device | RT-G2 Android TV box: Android 14, 4 ARMv8 cores running 32-bit (armeabi-v7a) userspace, 3.3 GiB RAM |
| seedpipe | TV app 0.1.0 at commit `a5e0801` (release build, armv7), cache 64 MiB, 3 torrents in its library |
| TorrServer | MatriX.152 `torrserver` linux/android-arm7 binary (official release), running under Termux, cache 64 MiB (`CacheSize`), RAM only (`UseDisk` false), 46 torrents in its database |
| Torrent | Ubuntu 26.04.1 desktop ISO, 6.04 GiB, 256 KiB pieces, same magnet for both (one tracker, `https://torrent.ubuntu.com/announce`, plus DHT) |
| Client | `curl` on the box itself, on loopback, so Wi-Fi to another machine is never the limit (players such as Vimu or MX Player read the same way) |

Method, per run, one server at a time: remove the torrent from both and wait 10 s; record idle memory; add the magnet and time until the file list is known; read the first 16 MiB (about 10 s of 1080p video); seek: 8 fresh range requests of 4 MiB at fixed points (30, 62, 15, 91, 47, 78, 5 and 55 % of the file); read 256 MiB from 20 % (capped at 90 s); remove the torrent; record the memory left 15 s later. CPU time comes from `/proc/<pid>/stat`, memory from `dumpsys meminfo` (PSS) and `/proc/<pid>/status` (RSS, threads), sampled every 2 s. Eight cold runs alternated the servers (sp ts ts sp ts sp sp ts), so swarm conditions drifting over the 10 minutes affected both equally. Raw results: [`bench/history/20261202-rtg2-vs-torrserver.jsonl`](../bench/history/20261202-rtg2-vs-torrserver.jsonl).

### Results

Medians of four cold runs each (32 seeks each).

| | seedpipe | TorrServer | |
|---|---|---|---|
| Magnet to file list | **1.2 s** | 3.8 s | seedpipe 3× faster |
| First 16 MiB (start of playback) | **2.5 s** | 5.4 s | seedpipe 2.2× faster |
| Seek, 4 MiB, median | **1.06 s** | 1.20 s | about even |
| Seek, 90th percentile | **1.71 s** | 1.86 s | about even |
| Seek, worst of 32 | 3.31 s | **2.00 s** | TorrServer |
| Sustained download | **16.8 MiB/s** (9.8–25.1) | 9.4 MiB/s (8.5–10.9) | seedpipe 1.8× |
| CPU time for the run (same bytes) | **21 s** | 85 s | seedpipe 4× less |
| Average CPU load while streaming | **54 %** of one core | 152 % (1.5 cores) | |
| Memory at rest (PSS) | **43 MiB** | 123 MiB | seedpipe about ⅓ |
| Memory while streaming (PSS, peak) | **117 MiB** | 177 MiB | |
| Memory 15 s after the stream (PSS) | **50 MiB** | 175 MiB | TorrServer keeps its peak |
| Threads | 35 | 45 | |

Notes on reading these:

- PSS is the fair memory figure on Android. seedpipe's RSS (147 MiB idle) mostly counts the Android framework pages every app shares with the system; its PSS, which splits shared pages among their users, is 43 MiB. TorrServer is a plain native process, so its RSS (108 MiB) and PSS (123 MiB, which includes 15 MiB swapped out) are close.
- seedpipe's process is the whole TV app, UI included. TorrServer's figure is the server alone, with no UI loaded; its official Android client (TorrServe) runs as a second app on top.
- TorrServer's memory did not come back down after a stream ended: 175 MiB 15 s later, against 177 MiB at peak, and in the earlier tests its resident memory (RSS) rose from run to run, from 50 to 147 MiB. seedpipe fell back to 50 MiB, as designed (free cache slabs are returned to the system after 5–10 s).
- TorrServer's idle figure may include state for its 46 stored torrents; seedpipe had 3. Neither had any of them active.
- Speeds come from a live public swarm. seedpipe's sustained rate ranged from 9.8 to 25.1 MiB/s, TorrServer's from 8.5 to 10.9 MiB/s. The start, CPU and memory gaps held in every single run; the seek medians were within run-to-run noise of each other.

#### Earlier runs the same evening

Before the seek fix in `a5e0801`, seedpipe's seeks had a long tail (90th percentile 3.2 s, worst 5.8 s, against TorrServer's 1.75 s and 2.65 s). The cause was a new request after a seek starting with loose deadlines, and the request it replaced keeping its readahead in flight for 3 s. After the fix, a seek-only run gave seedpipe a median of 0.80 s, a 90th percentile of 1.29 s and a worst case of 1.72 s, against TorrServer's 1.31 s, 1.47 s and 3.16 s in the same session.

## Size

| | seedpipe | TorrServer |
|---|---|---|
| Android TV package | **6.85 MiB** APK with only the armv7 build; 16.5 MiB with armv7 and arm64 (0.1.0) | TorrServe client APK 11.4 MiB (MatriX.145.Client), which then downloads the server binary |
| Engine / server binary | **7.7 MiB** `libseedpipe.so` (armv7), 11.0 MiB (arm64), in 1.2.1; 6.7 and 9.7 MiB in 0.1.0 | **61.4 MiB** `torrserver` (android-arm7), 61.8 MiB (android-arm64) |
| Total on the device | **7.1 MiB** code + 2.5 MiB data (Android's own accounting, 0.1.0) | about 73 MiB (client + server binary), plus a 16 MiB database file |
| Desktop binary | 12.4 MiB (macOS arm64, at `9732639`; 11.4 MiB in 0.1.0), 12.3 MiB (Linux x86_64 musl, 0.1.0) | 57–64 MiB per platform |

TorrServer's next generation ("Silo", a rewrite on its own branch) ships 32–39 MB binaries, but its README says it does not build or run yet.

## Features

| | seedpipe | TorrServer |
|---|---|---|
| Install on Android TV | One self-contained APK, sideloaded from the GitHub release (from 0.1.0) or built from source | Client APK, then the server is downloaded from inside it |
| Prebuilt releases | From 0.1.0, the first release: Linux, FreeBSD, macOS, Windows and Android command-line binaries, the TV APK, Homebrew and Scoop, a Docker image (amd64, arm64, arm/v7) | Every platform, Docker, AppImage, iOS framework; frequent releases (14 tags in Oct–Nov 2026) |
| Catalog integration | Lampa plugin served by seedpipe itself; replaces Lampa's torrent playback and its Torrents page | Native backend for Lampa, NUM, Media Station X |
| Search | None built in (via Lampa's parsers) | Rutor and Torznab (Jackett, Prowlarr) built in |
| Resume and watched | Shared across the CLI, web console, TV app and Lampa; next episode | Viewed and timecode tracking (timecodes new in MatriX.152) |
| Playback health | Needed vs actual rate per stream (ok / marginal / too slow), shown before and during playback | None |
| Metrics | Prometheus `/metrics` (peers, scheduler, cache, health, HTTP, host) | None |
| Security | Token in a header, loopback-only management by default, signed expiring player links, phone pairing by QR, DNS-rebinding and cross-site guards | Optional HTTP Basic accounts; media routes need no credentials; IP/Referer firewall |
| HTTPS | Own certificate (`--tls-cert`, `--tls-key`) or self-signed (`--tls-self-signed`) | Self-signed or own certificate, reloaded live; Let's Encrypt guides; force-HTTPS modes |
| Web UI | Console: library, add, sort and search, stats, settings, in-browser MP4/WebM player; API docs with Try it | Web UI: library, settings, cache view |
| API | REST under `/api/v1`, OpenAPI description, CORS for web apps | Action-style JSON, Swagger page, MCP endpoint for AI agents |
| DLNA | Yes, opt-in: in the TV app (**DLNA for smart TVs**, off by default) and on the command line (`serve --dlna`). Read-only, LAN-only, Continue watching and episode order, SRT subtitles for Samsung; tried by hand on a Samsung Tizen TV and a Mi TV box | Yes (optional) |
| FUSE, WebDAV, Telegram bot | No | Yes (optional) |
| Disk cache | No: RAM only, by design | Optional |
| Transcoding | No (non-goal) | GStreamer builds on desktop (not Android) |
| Subtitles | Sidecar SRT/VTT (as WebVTT), ASS/SSA; handed to external players | Sidecar SRT/ASS/SSA/VTT to WebVTT, cp1251 support |
| Peer encryption (MSE/PE) | Yes, preferred by default, with a plaintext fallback | Yes |
| BitTorrent v2 | No | No (only on an experimental branch) |
| Device testing | By hand: the RT-G2 box above; for DLNA, a Samsung Tizen TV and a Mi TV box | Wide real-world use |
| Community | One developer | 3,276 GitHub stars, 401 forks |

TorrServer facts come from its MatriX.152 release, README and `server/settings/btsets.go`, its issue tracker (memory reports such as #968, concurrency fixes #909, #916, #929, #982) and the TorrServe repository, checked on 2 December 2026.

## Reproducing

The TV runs use [`bench/vs_torrserver.py`](../bench/vs_torrserver.py) on a computer next to the box, and the Mac runs [`bench/vs_torrserver_desktop.py`](../bench/vs_torrserver_desktop.py) with both servers on the same machine; `SEEK_MODE=open` makes either seek with open ranges. The TV script drives both servers' APIs (seedpipe through `adb forward` of its loopback API, with the TV app's token; TorrServer on port 8090), runs `curl -r` on the box over `adb shell` for every read, and samples `/proc` and `dumpsys meminfo`. For a fair comparison, keep both caches equal, run one server at a time, alternate the order, start every run cold (torrent removed from both), and read on the device itself.

The 17 December TV runs used the TV script as it is against the two apps (and, for the earlier command-line series, with `SP_CLI=sp-121`, which measures a command-line build started on the box instead of the TV app); the Mac runs used the desktop script as it is.

The 11 and 12 December TV runs used working copies of the TV script that run several seedpipe builds side by side and 16 seeks per run, and the 12 December Mac runs a working copy of the desktop script that runs two seedpipe builds and records the MiB downloaded per seek; they are not in the repository. The open-range mode of `bench/vs_torrserver.py` needs curl 7.63 or newer on the box.
