# Monitoring seedpipe

**English** · [Русский](README.ru.md)

Two ways to watch a seedpipe server over time:

- **`collect.py`**: one Python 3 file, standard library only. It scrapes `/metrics` into a JSON-lines file and prints a plain-text report. Nothing to install.
- **Prometheus + Grafana**: `prometheus.yml` and `grafana/seedpipe-dashboard.json`, for graphs.

The metric names, including the process and host families (`process_*`, `seedpipe_process_*`, `seedpipe_host_*`), are listed in [docs/http-api.md](../docs/http-api.md#metrics). A metric the platform cannot read is left out, never reported as 0.

## The token

The TV refuses LAN requests to `/metrics` without the token; send it as `Authorization: Bearer <token>` (the only form accepted while **Control from network** is off). The token is the TV's management token, shown as **Management token** on the TV's **Phone** screen when **Control from network** or **Web apps** is on (it looks like `XXXX-XXXX`). It is not the one-time code under the QR code. Anyone who has it can manage the TV from the console. The TV listens on the network only while **Web console** (on by default), **Control from network** or **DLNA for smart TVs** is on; with all three off, scrape through `adb forward`.

```bash
printf '%s\n' 'XXXX-XXXX' > monitoring/.token   # your token
chmod 600 monitoring/.token
```

`monitoring/.token` and `monitoring/data/` are git-ignored. `/metrics` is plain HTTP, so the token crosses the network **in cleartext** on every scrape. Scrape only over a LAN you trust, or over Tailscale or an `adb forward`/SSH tunnel. **Settings > Phone and service > New sign-in code** on the TV changes the token. Update the file afterwards: the collector re-reads it before each scrape, and Prometheus re-reads its `credentials_file` too.

A desktop daemon (`seedpipe serve`) without a token answers loopback scrapes with no header. One with a token (`--token`, `SEEDPIPE_TOKEN` or `"token"` in the config file) wants the same `Authorization: Bearer` header, from loopback too: give the collector `--token-file`, and add an `authorization` block like the TV job's to the desktop job.

## Collector

```bash
# foreground; Ctrl-C stops it
python3 monitoring/collect.py collect --url http://192.168.1.50:7373/metrics

# detached; survives closing the terminal
nohup python3 monitoring/collect.py collect --url http://192.168.1.50:7373/metrics \
  > monitoring/data/collect.log 2>&1 &
echo $! > monitoring/data/collect.pid
kill "$(cat monitoring/data/collect.pid)"          # SIGTERM: stops cleanly
```

Create `monitoring/data/` first (`mkdir -p monitoring/data`) when redirecting the log there. The log gets one line at start, one each time scraping starts failing or recovers, and one at exit. It never contains the token.

- Output goes to `monitoring/data/<host>_<port>.jsonl` (`<host>.jsonl` when the URL has no port), one line per scrape: `{"ts": …, "ok": true, "samples": {"name{labels}": value}}`. A failed scrape (TV asleep, off or unreachable, 5 s timeout, a cut-off or non-HTTP response) is recorded as `{"ok": false, "error": "…", "samples": {}}`, and the collector keeps going.
- Options: `--interval 30` (seconds), `--out FILE`, `--token-file FILE`, `--count N` (stop after N scrapes). Without `--token-file` the token comes from `$SEEDPIPE_TOKEN`, then `monitoring/.token`.
- Size: every series is kept, about 250 of them (about half from the HTTP request counters and histograms), so a line is roughly 15 KB and a day at the 30 s default roughly 45 MB (half that at `--interval 60`). The file is never rotated. To start over, stop the collector and move the file away. The report also reads a file you trimmed with `tail`.

## Report

```bash
python3 monitoring/collect.py report monitoring/data/192.168.1.50_7373.jsonl            # everything
python3 monitoring/collect.py report monitoring/data/192.168.1.50_7373.jsonl --since 6h  # 90m, 2d, 1w …
```

The report fits in about 50 lines. It shows:

- **Window and gaps.** Scrapes ok or failed, and the longest offline stretches with the error.
- **Uptime and restarts.** An app restart is a change of `process_start_time_seconds`. An engine-only restart is a drop in `seedpipe_engine_uptime_seconds` with the same process, such as **Save and restart**.
- **Throughput.** Totals, averages and peaks for downloaded, uploaded and served bytes, and the duplicate share.
- **Peers.** Averages and peaks, the dial outcome mix, known-peer dial success against all dials, addresses discovered, DHT nodes and inbound connections.
- **Streams.** Opens, failures, watchdog escalations by level, and first-byte p50/p90.
- **Cache and scheduler.** Cache charged, live and capacity; evictions, steals and decommits; scheduler request totals.
- **Process and host.** RSS, the RSS high-water mark and host memory available, plus host total, cache limit, open fds against the maximum, threads and CPU %.

Counter totals add up the positive steps between scrapes. A drop, or a detected restart, counts as a reset, so restarts do not lose or invent traffic. Engine counters reset with the engine. `process_cpu_seconds_total` resets only with the process. Peaks are taken over single scrape intervals and skip offline gaps. First-byte quantiles are estimated from the bucket increases, the same way as Prometheus's `histogram_quantile`. A value past the last bucket shows as `>30s`.

`python3 monitoring/collect.py --selftest` checks the parser and the report logic against built-in data.

## Prometheus and Grafana

1. Put the token in `monitoring/.token` as above. In `monitoring/prometheus.yml`, replace `<tv-ip>` with the TV's IP (port 7373 unless the TV shows another). Optionally uncomment the desktop job. Relative paths in the file, such as `credentials_file: .token`, resolve against the file's own directory.
2. Run Prometheus.

   **Homebrew:**

   ```bash
   brew install prometheus grafana
   prometheus --config.file=monitoring/prometheus.yml \
     --storage.tsdb.path=monitoring/data/prometheus --storage.tsdb.retention.time=30d
   brew services start grafana          # http://localhost:3000, admin / admin
   ```

   **Docker:**

   ```bash
   docker network create mon
   docker run -d --name prometheus --network mon -p 9090:9090 \
     -v "$PWD/monitoring:/etc/prometheus:ro" -v seedpipe-prom:/prometheus \
     prom/prometheus --config.file=/etc/prometheus/prometheus.yml --storage.tsdb.retention.time=30d
   docker run -d --name grafana --network mon -p 3000:3000 -v seedpipe-grafana:/var/lib/grafana grafana/grafana
   ```

   On a Linux host, add `--user "$(id -u):$(id -g)"` to the Prometheus container: the image runs as `nobody`, which cannot read the `chmod 600` token, and the TV target then never authenticates. The named volume `seedpipe-prom` must then be writable by that user (or use a bind-mounted directory you own, such as `-v "$PWD/monitoring/data/prometheus:/prometheus"`). Docker Desktop on macOS usually does not need this.

   With Docker, the data source URL in Grafana is `http://prometheus:9090`. The desktop job does not work from a container, because `127.0.0.1` there is the container itself, and the daemon listens on `127.0.0.1:7373` by default. Use the Homebrew route for the desktop job.
3. Check `http://localhost:9090/targets`. The TV target should be **UP**. A 401 means the token is wrong. A timeout means the TV is asleep or unreachable.
4. In Grafana, go to **Connections > Data sources > Add > Prometheus** and enter `http://localhost:9090` (Homebrew). Set its **Scrape interval** to `30s` to match `prometheus.yml`, so `$__rate_interval` covers at least four scrapes; with the default 15s, one missed TV scrape leaves holes in the rate and quantile panels. Then go to **Dashboards > New > Import**, upload `monitoring/grafana/seedpipe-dashboard.json`, and pick that data source. Use the **Instance** selector at the top to switch between the TV and the desktop.

### Homebrew services, set up once

To keep both running in the background (and after login) with no clicks in Grafana:

1. Token: `mkdir -p /opt/homebrew/etc/seedpipe`, put the token in `/opt/homebrew/etc/seedpipe/tv.token` and `chmod 600` it. The token lives outside the repo because launchd services may not be allowed to read `~/Documents`.
2. Append the `seedpipe-tv` job from `monitoring/prometheus.yml` to `/opt/homebrew/etc/prometheus.yml`, with the TV's IP as target and `credentials_file: /opt/homebrew/etc/seedpipe/tv.token`. Check it with `promtool check config /opt/homebrew/etc/prometheus.yml`.
3. Copy the dashboard to `/opt/homebrew/etc/grafana/dashboards/`, and add two provisioning files under `/opt/homebrew/etc/grafana/provisioning/`:

   ```yaml
   # datasources/prometheus.yaml
   apiVersion: 1
   datasources:
     - name: Prometheus
       uid: prometheus
       type: prometheus
       access: proxy
       url: http://127.0.0.1:9090
       isDefault: true
       jsonData:
         timeInterval: 30s
   ```

   ```yaml
   # dashboards/seedpipe.yaml
   apiVersion: 1
   providers:
     - name: seedpipe
       folder: Seedpipe
       type: file
       allowUiUpdates: true
       options:
         path: /opt/homebrew/etc/grafana/dashboards
   ```

4. In `/opt/homebrew/etc/grafana/grafana.ini`, under `[paths]` set `provisioning = /opt/homebrew/etc/grafana/provisioning`, and under `[server]` set `http_addr = 127.0.0.1` so the default `admin` login is not reachable from the LAN.
5. `brew services start prometheus` and `brew services start grafana`. Open `http://127.0.0.1:3000/d/seedpipe`, sign in (`admin` / `admin` the first time, then set a password). `brew services stop prometheus grafana` stops both. Homebrew's Prometheus keeps 15 days of data by default; add `--storage.tsdb.retention.time=30d` to `/opt/homebrew/etc/prometheus.args` for more.

After editing the dashboard JSON in the repo, copy it again; Grafana picks up the change within a minute.

The dashboard rows are Overview, Throughput, Streaming, Peers & discovery, Cache, Scheduler, and Process & host. Counters are shown as `rate()` per second or per minute. First-byte p50/p90/p99 come from `histogram_quantile` over the bucket rates, so those lines stay empty while no stream opens.
