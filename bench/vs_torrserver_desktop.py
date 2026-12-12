#!/usr/bin/env python3
"""seedpipe daemon vs TorrServer on the same desktop machine (macOS), per docs/vs-torrserver.md.

usage: vs_torrserver_desktop.py ORDER OUT.jsonl     (ORDER like "sp ts ts sp ts sp sp ts")

The same workload as vs_torrserver.py (the Android TV run), on this machine:
start both servers first, each with a 64 MiB RAM cache and its defaults otherwise,

  SEEDPIPE_TOKEN=... seedpipe serve --listen 127.0.0.1:17390 --state-dir DIR --cache 64MiB
  TorrServer --port 18090 --ip 127.0.0.1 --path DIR     (CacheSize 64 MiB, UseDisk false by default)

and set SEEDPIPE_TOKEN for this script. Memory is the process's physical footprint
(`footprint`, the figure Activity Monitor shows as Memory) and RSS (`ps`); CPU is
user + system time from `ps`. Reads go through curl on loopback, as a local player's would.

SEEK_MODE=open makes each seek ask for `bytes=a-` and close the connection after
4 MiB, as a player does; the default, closed, asks for `bytes=a-(a+4MiB-1)`.
SP_URL picks which seedpipe daemon "sp" means, so two builds can take turns.
"""
import json, os, re, subprocess, sys, threading, time, urllib.request

IH = "5b1e0d988fc7a0c9e99bd852071681a59974b39f"
MAGNET = f"magnet:?xt=urn:btih:{IH}&tr=https%3A%2F%2Ftorrent.ubuntu.com%2Fannounce"
# EXTRA_TRACKERS=FILE adds one tracker per line to the magnet both servers get.
if os.environ.get("EXTRA_TRACKERS"):
    import urllib.parse
    for line in open(os.environ["EXTRA_TRACKERS"]):
        if line.strip():
            MAGNET += "&tr=" + urllib.parse.quote(line.strip(), safe="")
SP = os.environ.get("SP_URL", "http://127.0.0.1:17390")
TS = os.environ.get("TS_URL", "http://127.0.0.1:18090")
SEEKS = [0.30, 0.62, 0.15, 0.91, 0.47, 0.78, 0.05, 0.55]
SEEK_MODE = os.environ.get("SEEK_MODE", "closed")
assert SEEK_MODE in ("closed", "open"), SEEK_MODE
MIB = 1 << 20
TOKEN = os.environ["SEEDPIPE_TOKEN"]


def http(method, url, body=None, headers=None):
    data = json.dumps(body).encode() if body is not None else None
    r = urllib.request.Request(url, data=data, method=method, headers=headers or {})
    try:
        with urllib.request.urlopen(r, timeout=60) as f:
            raw = f.read()
            return f.status, (json.loads(raw) if raw else None)
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode(errors="replace")


def sp_req(method, path, body=None):
    return http(method, SP + path, body, {"Authorization": "Bearer " + TOKEN, "Content-Type": "application/json"})


def ts_req(path, body):
    code, out = http("POST", TS + path, body, {"Content-Type": "application/json"})
    return out


def pid_of(server):
    pat = "seedpipe[^ ]* serve --listen " + SP.split("//")[1] if server == "sp" else "TorrServer.* --port " + TS.rsplit(":", 1)[1]
    out = subprocess.run(["pgrep", "-f", pat], capture_output=True, text=True).stdout.split()
    if not out:
        raise SystemExit(f"{server} not running")
    return int(out[0])


def cpu_seconds(s):
    # ps time: [[dd-]hh:]mm:ss.cc
    parts = s.strip().replace("-", ":").split(":")
    secs = 0.0
    for p in parts:
        secs = secs * 60 + float(p)
    return secs


def mem(pid):
    ps = subprocess.run(["ps", "-o", "rss=,time=", "-p", str(pid)], capture_output=True, text=True).stdout.split()
    rss, cpu = int(ps[0]) / 1024, cpu_seconds(ps[1])
    thr = len(subprocess.run(["ps", "-M", "-p", str(pid)], capture_output=True, text=True).stdout.splitlines()) - 1
    fp = subprocess.run(["footprint", "-p", str(pid)], capture_output=True, text=True).stdout
    m = re.search(r"Footprint:\s+([\d.]+)\s+(KB|MB|GB)", fp)
    foot = float(m.group(1)) * {"KB": 1 / 1024, "MB": 1, "GB": 1024}[m.group(2)] if m else None
    return dict(foot=foot, rss=rss, thr=thr, cpu=cpu)


def curl(url, rng, max_time=60):
    out = subprocess.run(["curl", "-s", "-o", "/dev/null", "-m", str(max_time), "-r", rng,
                          "-w", "%{http_code} %{size_download} %{time_total}", url],
                         capture_output=True, text=True, timeout=max_time + 30).stdout
    code, size, t = out.split()
    return int(code), int(size), float(t)


def curl_open(url, a, n, max_time=60):
    # bytes=a- and hang up after n bytes: head exits, curl's next write fails and it
    # stops (exit 23). -w goes to stderr so the body can go through the pipe. The
    # byte count is what head passed on: curl's size_download leaves out the chunk
    # whose write failed, so it can read a few KiB short of n.
    cmd = (f"curl -s -m {max_time} -r {a}- -w '%{{stderr}}%{{http_code}} %{{size_download}} %{{time_total}}' "
           f"'{url}' | head -c {n} | wc -c")
    p = subprocess.run(["sh", "-c", cmd], capture_output=True, text=True, timeout=max_time + 30)
    code, size, t = p.stderr.split()
    return int(code), int(p.stdout), float(t)


def seek(url, a):
    if SEEK_MODE == "open":
        return curl_open(url, a, 4 * MIB)
    return curl(url, f"{a}-{a + 4 * MIB - 1}")


def remove_all():
    sp_req("DELETE", f"/api/v1/torrents/{IH}")
    ts_req("/torrents", {"action": "rem", "hash": IH})


def run(server):
    remove_all()
    time.sleep(10)
    pid = pid_of(server)
    idle = mem(pid)
    samples, stop = [], threading.Event()

    def sampler():
        while not stop.is_set():
            try:
                samples.append(mem(pid))
            except Exception:
                pass
            stop.wait(2)

    t0 = time.monotonic()
    th = threading.Thread(target=sampler, daemon=True); th.start()

    if server == "sp":
        while True:
            code, body = sp_req("POST", "/api/v1/torrents", {"link": MAGNET})
            if code != 503:
                break
            time.sleep(0.2)
        assert code in (200, 201), (code, body)
        while True:
            code, files = sp_req("GET", f"/api/v1/torrents/{IH}/files")
            if code == 200 and files:
                break
            time.sleep(0.05)
        meta = time.monotonic() - t0
        f = max(files, key=lambda x: x["bytes"])
        size = f["bytes"]
        code, pb = sp_req("POST", f"/api/v1/torrents/{IH}/playback", {"file": f["index"], "ttl_seconds": 3600})
        url = SP + pb["path"]
    else:
        ts_req("/torrents", {"action": "add", "link": MAGNET, "save_to_db": False})
        while True:
            t = ts_req("/torrents", {"action": "get", "hash": IH})
            if isinstance(t, dict) and t.get("file_stats"):
                break
            time.sleep(0.05)
        meta = time.monotonic() - t0
        f = max(t["file_stats"], key=lambda x: x["length"])
        size = f["length"]
        url = f"{TS}/stream?link={IH}&index={f['id']}&play"

    code, n, first = curl(url, f"0-{16 * MIB - 1}")
    assert code == 206 and n == 16 * MIB, (code, n)
    seeks = []
    for frac in SEEKS:
        a = int(size * frac) & ~0xFFFF
        code, n, t = seek(url, a)
        assert code == 206 and n == 4 * MIB, (code, n)
        seeks.append(round(t, 2))
    # Peer and request state once a second during the sustained read.
    swarm, sstop = [], threading.Event()

    def swarm_sampler():
        while not sstop.is_set():
            try:
                if server == "sp":
                    c, s = sp_req("GET", f"/api/v1/torrents/{IH}/status")
                    if c == 200:
                        swarm.append(dict(connected=s["peers"]["connected"], unchoked=s["peers"]["unchoked"],
                                          on_wire=s["requests"]["on_wire"], depth=s["requests"]["target_depth"],
                                          reserved_mib=round(s["cache"]["reserved_bytes"] / MIB, 1),
                                          partial=s["cache"]["pieces_partial"],
                                          verified=s["cache"]["pieces_verified_resident"]))
                else:
                    s = ts_req("/torrents", {"action": "get", "hash": IH})
                    if isinstance(s, dict):
                        swarm.append(dict(connected=s.get("active_peers"), total=s.get("total_peers"),
                                          seeders=s.get("connected_seeders")))
            except Exception:
                pass
            sstop.wait(1)

    sth = threading.Thread(target=swarm_sampler, daemon=True); sth.start()
    a = int(size * 0.20) & ~0xFFFF
    code, n, t = curl(url, f"{a}-{a + 256 * MIB - 1}", max_time=90)
    sustained = n / MIB / t
    sstop.set(); sth.join()
    elapsed = time.monotonic() - t0
    stop.set(); th.join()
    end = mem(pid)
    allm = samples + [end]
    remove_all()
    time.sleep(15)
    after = mem(pid)
    cpu = end["cpu"] - idle["cpu"]
    return {
        "server": server, "at": time.strftime("%H:%M:%S"), "seek_mode": SEEK_MODE,
        "sp_url": SP if server == "sp" else None,
        "idle_foot_mib": round(idle["foot"], 1), "idle_rss_mib": round(idle["rss"], 1), "idle_threads": idle["thr"],
        "metadata_s": round(meta, 2), "first16_s": round(first, 2), "seeks_s": seeks,
        "sustained_mib_s": round(sustained, 2), "sustained_mib": round(n / MIB, 1),
        "cpu_s": round(cpu, 1), "cpu_pct": round(100 * cpu / elapsed, 1), "elapsed_s": round(elapsed, 1),
        "peak_foot_mib": round(max(m["foot"] for m in allm), 1), "peak_rss_mib": round(max(m["rss"] for m in allm), 1),
        "peak_threads": max(m["thr"] for m in allm), "after_foot_mib": round(after["foot"], 1),
        "after_rss_mib": round(after["rss"], 1),
        "trackers": MAGNET.count("&tr="),
        "swarm": {k: sorted(x[k] for x in swarm if x.get(k) is not None)[len(swarm) // 2] if swarm else None
                  for k in (swarm[0].keys() if swarm else [])},
    }


if __name__ == "__main__":
    order, out = sys.argv[1].split(), sys.argv[2]
    for s in order:
        r = run(s)
        print(json.dumps(r), flush=True)
        with open(out, "a") as fh:
            fh.write(json.dumps(r) + "\n")
