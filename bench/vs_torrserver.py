#!/usr/bin/env python3
"""seedpipe TV app vs TorrServer on the same Android box, per docs/vs-torrserver.md.

usage: vs_torrserver.py TOKEN ORDER OUT.jsonl     (ORDER like "sp ts ts sp ts sp sp ts")
SP_CLI=NAME measures a command-line build instead of the TV app: the process NAME
(for example sp-121, started on the box as `./sp-121 serve --profile tv --cache 64MiB
--listen 127.0.0.1:7390 --state-dir DIR`), called on the box itself, where loopback
needs no token (pass "-" for TOKEN). SP_CLI_URL changes its address.
SEEK_ONLY=1 runs 16 seeks and skips the sustained read.
SEEK_MODE=open makes each seek ask for `bytes=a-` and close the connection after
4 MiB, as a player does; the default, closed, asks for `bytes=a-(a+4MiB-1)`.
Needs: adb device selected (ANDROID_SERIAL), `adb forward tcp:17374 tcp:7373`.

The 2026-12-04 runs in bench/history (*-v0.1.0-vs-torrserver*.jsonl and
*-v0.1.0-readme-workload-evening.jsonl) were taken before the CPU fields were
fixed: their cpu_s and cpu_pct count system time plus children's user time,
not the process's own user and system time, so they undercount both servers.
"""
import json, os, re, subprocess, sys, threading, time, urllib.request

IH = "5b1e0d988fc7a0c9e99bd852071681a59974b39f"
MAGNET = f"magnet:?xt=urn:btih:{IH}&tr=https%3A%2F%2Ftorrent.ubuntu.com%2Fannounce"
SP_CLI = os.environ.get("SP_CLI")
SP = os.environ.get("SP_CLI_URL", "http://127.0.0.1:7390") if SP_CLI else "http://127.0.0.1:17374"
TS = "http://127.0.0.1:8090"
SEEKS = [0.30, 0.62, 0.15, 0.91, 0.47, 0.78, 0.05, 0.55]
SEEK_ONLY = os.environ.get("SEEK_ONLY") == "1"
if SEEK_ONLY:
    SEEKS += [0.38, 0.70, 0.22, 0.85, 0.10, 0.66, 0.42, 0.96]
SEEK_MODE = os.environ.get("SEEK_MODE", "closed")
assert SEEK_MODE in ("closed", "open"), SEEK_MODE
MIB = 1 << 20
TOKEN = sys.argv[1]


def sh(cmd, timeout=200):
    return subprocess.run(["adb", "shell", cmd], capture_output=True, text=True, timeout=timeout).stdout


def sp_req(method, path, body=None):
    if SP_CLI:
        # The command-line build listens on the box's loopback only: call it there.
        arg = "" if body is None else f"-H 'Content-Type: application/json' -d '{json.dumps(body)}'"
        out = sh(f"curl -s -m 60 -X {method} {arg} -w '\\n%{{http_code}}' {SP}{path}")
        text, _, code = out.rpartition("\n")
        try:
            return int(code), json.loads(text) if text.strip() else None
        except ValueError:
            return int(code or 0), text
    data = json.dumps(body).encode() if body is not None else None
    r = urllib.request.Request(SP + path, data=data, method=method,
                               headers={"Authorization": "Bearer " + TOKEN, "Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(r, timeout=60) as f:
            raw = f.read()
            return f.status, (json.loads(raw) if raw else None)
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode(errors="replace")


def ts_req(path, body):
    # TorrServer listens on the box only via its own port; call it on the device.
    out = sh(f"curl -s -m 60 -X POST -d '{json.dumps(body)}' {TS}{path}")
    try:
        return json.loads(out) if out.strip() else None
    except ValueError:
        return out


def pid_of(server):
    name = (SP_CLI or "io.seedpipe.tv") if server == "sp" else "torrserver"
    for line in sh("ps -A -o PID,NAME").splitlines():
        p = line.split()
        if len(p) == 2 and p[1] == name:
            return int(p[0])
    raise SystemExit(f"{name} not running")


def mem(pid):
    out = sh(f"cat /proc/{pid}/status; cat /proc/{pid}/stat; dumpsys meminfo {pid} | grep -E 'TOTAL( PSS)?:? '")
    rss = int(re.search(r"VmRSS:\s+(\d+)", out).group(1)) / 1024
    thr = int(re.search(r"Threads:\s+(\d+)", out).group(1))
    # stat[0] is field 4 (ppid): utime and stime (fields 14 and 15) are 10 and 11.
    stat = re.search(r"\) \S+ (.*)", out).group(1).split()
    cpu = (int(stat[10]) + int(stat[11])) / 100.0
    m = re.search(r"TOTAL PSS:\s+(\d+)", out) or re.search(r"TOTAL\s+(\d+)", out)
    pss = int(m.group(1)) / 1024 if m else None
    return dict(pss=pss, rss=rss, thr=thr, cpu=cpu)


def curl(url, rng, max_time=60):
    out = sh(f"curl -s -o /dev/null -m {max_time} -r {rng} -w '%{{http_code}} %{{size_download}} %{{time_total}}' '{url}'",
             timeout=max_time + 30)
    code, size, t = out.split()
    return int(code), int(size), float(t)


def curl_open(url, a, n, max_time=60):
    # bytes=a- and hang up after n bytes: head exits, curl's next write fails and it
    # stops. -w goes to stderr (a file on the box) so the body can go through the pipe.
    # The byte count is what head passed on: curl's size_download leaves out the
    # chunk whose write failed, so it can read a few KiB short of n.
    w = "/data/local/tmp/seek-w.txt"
    out = sh(f"curl -s -m {max_time} -r {a}- -w '%{{stderr}}%{{http_code}} %{{size_download}} %{{time_total}}' "
             f"'{url}' 2>{w} | head -c {n} | wc -c; cat {w}; rm -f {w}", timeout=max_time + 30)
    got, code, size, t = out.split()
    return int(code), int(got), float(t)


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
        # 503 torrent-unavailable: metadata still resolving when the add's own wait
        # ended. Keep asking; the time counts towards metadata_s.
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
        url = (SP if SP_CLI else "http://127.0.0.1:7373") + pb["path"]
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
    if SEEK_ONLY:
        n, sustained = 0, 0.0
    else:
        a = int(size * 0.20) & ~0xFFFF
        code, n, t = curl(url, f"{a}-{a + 256 * MIB - 1}", max_time=90)
        sustained = n / MIB / t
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
        "idle_pss_mib": round(idle["pss"], 1), "idle_rss_mib": round(idle["rss"], 1), "idle_threads": idle["thr"],
        "metadata_s": round(meta, 2), "first16_s": round(first, 2), "seeks_s": seeks,
        "sustained_mib_s": round(sustained, 2), "sustained_mib": round(n / MIB, 1),
        "cpu_s": round(cpu, 1), "cpu_pct": round(100 * cpu / elapsed, 1), "elapsed_s": round(elapsed, 1),
        "peak_pss_mib": round(max(m["pss"] for m in allm), 1), "peak_rss_mib": round(max(m["rss"] for m in allm), 1),
        "peak_threads": max(m["thr"] for m in allm), "after_pss_mib": round(after["pss"], 1),
    }


if __name__ == "__main__":
    order, out = sys.argv[2].split(), sys.argv[3]
    for s in order:
        r = run(s)
        print(json.dumps(r), flush=True)
        with open(out, "a") as fh:
            fh.write(json.dumps(r) + "\n")
