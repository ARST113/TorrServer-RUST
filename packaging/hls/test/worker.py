#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Run seedpipe-hls-worker on small films and check that it converts them.

Usage: worker.py WORKER

seek.mkv: a seek that reaches splitmuxsink while it collects a GOP makes the
worker abort or hang. That is a race, so it is tried many times at once: without
hold_until_seek() in worker.c, about half the tries fail on this film, which has
short GOPs and few frames.

late-audio.mkv, short-audio.mkv: 12 s of video. The AAC sound lasts from 4 to
17 s, the AC-3 sound from 0 to 3 s. Without fill_audio() and the larger audio
queue the worker hangs on both.

Each keyframe starts a Matroska cluster, so every GStreamer version starts
exactly at the one sought. The films were made with:

  V="-f lavfi -i color=gray:s=64x36:r=10:d=12"
  X="-c:v libx264 -preset veryfast -bf 0 -g 10 -pix_fmt yuv420p \
    -cluster_time_limit 999 \
    -fflags +bitexact -flags:v +bitexact -flags:a +bitexact"
  ffmpeg $V -f lavfi -i anullsrc=r=48000:cl=mono -t 12 \
    $X -c:a aac -b:a 32k seek.mkv
  ffmpeg $V -itsoffset 4 -f lavfi -i sine=r=48000:d=13 \
    $X -c:a aac -b:a 16k late-audio.mkv
  ffmpeg $V -f lavfi -i sine=r=48000:d=3 \
    $X -c:a ac3 -b:a 32k -ac 1 short-audio.mkv
"""

import json
import os
import re
import subprocess
import sys
import tempfile
import threading
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

PARALLEL = 8
LIMIT_S = 30
FILM_S = 12
FILMS = {path.name: path.read_bytes() for path in Path(__file__).parent.glob("*.mkv")}
# Film, start in seconds, tries. The second start of late-audio.mkv is in its
# sound, which then outlasts the video; that of short-audio.mkv is after it.
CASES = [
    ("seek.mkv", 6, 24),
    ("late-audio.mkv", 0, 4),
    ("late-audio.mkv", 8, 4),
    ("short-audio.mkv", 0, 4),
    ("short-audio.mkv", 6, 4),
]


class Source(BaseHTTPRequestHandler):
    """The films with byte ranges, which http.server does not serve."""

    protocol_version = "HTTP/1.1"

    def do_GET(self):
        film = FILMS[self.path.strip("/")]
        first, last = 0, len(film) - 1
        asked = re.fullmatch(r"bytes=(\d+)-(\d*)", self.headers.get("Range", ""))
        if asked:
            first = int(asked[1])
            last = min(int(asked[2] or last), last)
        self.send_response(206 if asked else 200)
        self.send_header("Accept-Ranges", "bytes")
        if asked:
            self.send_header("Content-Range", f"bytes {first}-{last}/{len(film)}")
        self.send_header("Content-Length", str(last - first + 1))
        self.end_headers()
        if self.command == "GET":
            self.wfile.write(film[first : last + 1])

    do_HEAD = do_GET

    def log_message(self, *args):
        pass


class Server(ThreadingHTTPServer):
    daemon_threads = True
    request_queue_size = 64

    def handle_error(self, request, client_address):
        pass  # The worker drops a connection whenever it seeks.


def audio_times(segment):
    """The times in seconds of the audio packets in an MPEG-TS segment."""
    times = []
    for at in range(0, len(segment), 188):
        packet = segment[at : at + 188]
        if not packet[1] & 0x40:
            continue  # Not the start of a PES packet.
        pes = packet[4 + (1 + packet[4] if packet[3] & 0x20 else 0) :]
        if pes[:3] == b"\0\0\1" and 0xC0 <= pes[3] < 0xE0 and pes[7] & 0x80:
            a, b, c, d, e = pes[9:14]
            pts = (a >> 1 & 7) << 30 | b << 22 | (c >> 1) << 15 | d << 7 | e >> 1
            times.append(pts / 90000)
    return times


def convert(worker, url, start):
    """Convert from `start` to the end; return what went wrong, if anything."""
    env = {k: v for k, v in os.environ.items() if not k.lower().endswith("_proxy")}
    with tempfile.TemporaryDirectory() as directory:
        Path(directory, "rate").write_text("200")
        try:
            done = subprocess.run(
                [worker, url, str(start * 1000)],
                cwd=directory,
                env=env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
                timeout=LIMIT_S,
            )
        except subprocess.TimeoutExpired:
            return f"hung for {LIMIT_S} s"
        if done.returncode != 0:
            return f"exit {done.returncode}: {done.stderr.decode(errors='replace').strip()}"
        timing = json.loads(Path(directory, "timing.json").read_text())
        playlist = Path(directory, "index.m3u8").read_text()
        length = sum(map(float, re.findall(r"#EXTINF:([\d.]+)", playlist)))
        if timing["start_ms"] != start * 1000 or abs(length - (FILM_S - start)) > 0.5:
            return f"started at {timing['start_ms']} ms and lasted {length} s"
        # Sound or silence throughout, as browsers wait at a hole.
        times = []
        for segment in re.findall(r"^segment\d+\.ts$", playlist, re.M):
            times += audio_times(Path(directory, segment).read_bytes())
        steps = [after - before for before, after in zip(times, times[1:])]
        if not steps or min(steps) <= 0 or max(steps) > 0.1:
            return f"uneven audio: {len(times)} packets, steps {min(steps, default=0)} to {max(steps, default=0)} s"
        if times[-1] - times[0] < FILM_S - start - 0.3:
            return f"only {times[-1] - times[0]} s of audio"
    return None


def main():
    worker = str(Path(sys.argv[1]).resolve())
    server = Server(("127.0.0.1", 0), Source)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    failed = False
    for film, start, tries in CASES:
        url = f"http://127.0.0.1:{server.server_port}/{film}"
        with ThreadPoolExecutor(PARALLEL) as pool:
            results = list(pool.map(lambda _: convert(worker, url, start), range(tries)))
        failures = [result for result in results if result]
        for failure in failures:
            print(failure, file=sys.stderr)
        print(f"{film} from {start} s: {tries - len(failures)} of {tries} converted", flush=True)
        failed = failed or bool(failures)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
