<p align="center">
  <img src="docs/seedpipe-icon.svg" alt="" width="96" height="96">
</p>

<h1 align="center">seedpipe</h1>

<p align="center">
  <strong>Instant torrent streaming for any player, from a tiny Rust engine with a hard memory cap.</strong>
</p>

<p align="center">
  <a href="https://github.com/lieranderl/seedpipe/releases/latest"><img src="https://img.shields.io/github/v/release/lieranderl/seedpipe?color=yellow" alt="Latest release"></a>
  <a href="https://github.com/lieranderl/seedpipe/actions/workflows/ci.yml"><img src="https://github.com/lieranderl/seedpipe/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI status"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue" alt="License: Apache-2.0"></a>
  <img src="https://img.shields.io/badge/rust-1.95%2B-orange" alt="Rust 1.95 or newer">
  <img src="https://img.shields.io/badge/platforms-Linux%20%7C%20macOS%20%7C%20Windows%20%7C%20Android%20TV%20%7C%20FreeBSD-lightgrey" alt="Platforms: Linux, macOS, Windows, Android TV, FreeBSD">
</p>

<p align="center">
  <strong>English</strong> | <a href="README.ru.md">Русский</a> | <a href="#support-the-project">♥ Support the project</a>
</p>

seedpipe turns a magnet link, `.torrent` file or info hash into an HTTP stream that VLC, mpv, IINA, MX Player, Vimu or a browser can play and seek while the pieces are still arriving. Media never touches the disk: it lives in a RAM cache with a hard cap, which grows only while a stream downloads flat out and the system has memory to spare, and memory goes back to the system seconds after a stream ends.

The same engine runs as a single command-line binary, as a daemon with a REST API, a web console and an optional DLNA server for smart TVs, and inside an Android TV app.

<p align="center">
  <img src="docs/images/console-library.jpg" alt="The web console: a stream in progress with its health, Continue watching and the library" width="49%">
  <img src="docs/images/console-player.jpg" alt="The browser player with live torrent statistics" width="49%">
</p>
<p align="center"><sub>The web console playing <a href="https://durian.blender.org">Sintel</a>. Films and posters © Blender Foundation, CC BY.</sub></p>

<p align="center">
  <img src="docs/images/tv-home.jpg" alt="The Android TV app: Continue watching and the film library" width="49%">
  <img src="docs/images/tv-film.jpg" alt="A film's page in the Android TV app while it streams: speed, buffer, peers and health" width="49%">
</p>
<p align="center"><sub>The Android TV app with films from the <a href="https://studio.blender.org/films/">Blender Foundation</a>, CC BY.</sub></p>

The Android TV app, web console, API errors, Lampa plugin and browser extension come in English, Russian, Ukrainian, Belarusian, French and Simplified Chinese; the guides in English and Russian (see [Documentation](#documentation)).

Standard Lampa TorrServer clients can use the optional [native Rust compatibility endpoint](docs/torrserver.md); no Python sidecar is required.

## Quick start

Install it ([every other way](docs/install.md), including Docker and release archives):

```bash
brew install lieranderl/seedpipe/seedpipe        # macOS and Linux
```

```powershell
scoop bucket add seedpipe https://github.com/lieranderl/scoop-seedpipe; scoop install seedpipe   # Windows
```

**Play a torrent now.** `stream` buffers just long enough for your connection, starts the player and stops when the player exits. The example is [Sintel](https://durian.blender.org), an open film from the Blender Foundation:

```bash
seedpipe stream 'magnet:?xt=urn:btih:08ada5a7a6183aae1e09d831df6748d566095a10&dn=Sintel&tr=udp%3A%2F%2Ftracker.opentrackr.org%3A1337%2Fannounce' --exec 'mpv {url}'
```

**Keep a library and resume later.** Start the daemon with the web console:

```bash
seedpipe serve --web-ui            # console at http://127.0.0.1:7373/ui
```

`play` adds the torrent, picks the main video or the next episode, buffers and starts the player. The next `play` resumes where you stopped:

```bash
seedpipe play 'magnet:?xt=urn:btih:…' --exec mpv
seedpipe play 'part of the title' --exec mpv
```

**Android TV.** Download `seedpipe-tv-X.Y.Z.apk` from the [latest release](https://github.com/lieranderl/seedpipe/releases/latest) and sideload it. Open Seedpipe on the TV, add a magnet with the remote or from a phone (the **Phone** button shows a QR code that signs the phone in to the console), and pick a player. See [Android TV](docs/android-tv.md).

**Which version is this?** `seedpipe --version` prints it with the platform (and the commit and date in release builds); the web console's footer and the TV app's **Settings > About** show it too. Include it when you report a problem.

## Why seedpipe

Torrent streaming is usually a sequential mode added to a general-purpose client, or a large server built for a NAS. seedpipe is designed only for playback, and for small devices:

- **Playback comes first.** A deadline-driven scheduler fetches the bytes the player needs next before anything else, and races slow peers for the first blocks after a seek.
- **It stays light.** The standard binary has no runtime dependencies and is about 12–14 MiB on Linux, macOS and Android (18 MiB on Windows); the engine inside the TV app is 7–11 MiB. RAM use is capped by design, so it suits TV boxes with 1–2 GiB of memory, single-board computers and small home servers.
- **It works with your player.** Plain HTTP byte ranges and M3U playlists, with no player or browser plugin to install.

Measured on 17 December 2026 on an Android TV box, both installed as their Android apps, against TorrServer, the server that torrent catalog apps such as Lampa usually play through: same torrent, same 64 MiB cache, cold runs taking turns ([full benchmark, the Mac runs and caveats](docs/vs-torrserver.md)):

| On the TV box, medians | seedpipe 1.2.1 | TorrServer | |
|---|---|---|---|
| CPU time for a session of 16 seeks | **16 s** | 60 s | 3.7× less |
| Memory at rest, the whole app (PSS) | **46 MiB** | 153 MiB | 3.3× less |
| Memory while streaming, peak, the whole app (PSS) | **115 MiB** | 248 MiB | 2.2× less |
| Engine binary (armv7) | **7.7 MiB** | 61.4 MiB | 8× smaller |
| Magnet to file list | **0.65 s** | 2.04 s | 3× sooner |
| Seek, open range as players send | 1.32 s | 1.45 s | even |
| Sustained download (2.4 GHz Wi-Fi) | 8.1 MiB/s | 7.8 MiB/s | even |
| Magnet to the first 16 MiB | 6.1 s | 5.4 s | even |

The same speed for a fraction of the CPU and memory: seeks, sustained speed and the start of playback are within noise of TorrServer's on the box, where TorrServer is a client app (92 MiB) plus its server. On a Mac seedpipe starts sooner (first 16 MiB in 0.66 against 1.14 s) and uses a third of the CPU, while TorrServer still seeks faster with open ranges (0.16 against 0.26 s) and keeps a shorter worst-case seek on the box. The swarm moves speeds from day to day more than the servers do. While a stream reads on flat out, the cache burst lets the cache grow above `--cache` (up to 256 MiB on desktop and 128 MiB on the TV, only into free memory); it does not grow for seeking players. TorrServer also has far more features.

## Features

- **Streaming for any player.** HTTP byte ranges, M3U playlists and sidecar subtitles (SRT, WebVTT, ASS/SSA), with seeking while pieces arrive.
- **Stream health.** Before and during playback, seedpipe compares the bitrate the file needs with the rate the swarm delivers, and reports each stream as `ok`, `marginal` or `too slow`.
- **A library that remembers.** Resume points, watched marks, Continue watching and next episode, shared across the CLI, the web console, the TV app and Lampa.
- **A web console.** Add, sort and search torrents, watch live statistics, change settings and play in the browser: MP4 and WebM directly, MKV with the optional [HLS package](docs/install.md#desktop-browser-playback-with-hls).
- **An Android TV app** with the engine built in: one APK, no separate server, updates from inside the app.
- **Integrations.** A [Lampa plugin](docs/lampa.md) served by seedpipe itself, a [Chrome extension](docs/browser-extension.md), an opt-in [DLNA server](docs/guide.md#dlna-for-smart-tvs) for smart TVs, Kodi and VLC, and a REST API with an OpenAPI description.
- **Safe to leave running.** Management is loopback-only by default; token auth, signed expiring links for players, one-time pairing codes and QR sign-in for phones, DNS-rebinding and cross-site guards, optional HTTPS.
- **A full BitTorrent client underneath.** TCP and uTP, IPv4 and IPv6, DHT, trackers, PEX, local discovery, UPnP and NAT-PMP port mapping, rate limits, and smart-ban for peers that send corrupt data.
- **Observable.** Prometheus `/metrics` on every platform including the TV, a ready-made [Grafana dashboard](monitoring/README.md), `seedpipe status --watch` and `seedpipe doctor`.

The [full feature list](docs/features.md) has every detail.

## Status and limits

seedpipe is young: the first release was in December 2026, and it has one developer.

- **1.x is stable.** From 1.0.0 the `/api/v1` REST API, the CLI flags, the configuration and the storage format stay compatible across 1.x releases; the [changelog](CHANGELOG.md) lists every change.
- **It has run on few devices.** So far it has been tried by hand on a Mac, two Android TV boxes and, over DLNA, one Samsung TV; Linux and Windows are covered by the automated tests. If you run it on something else, please [tell us how it went](https://github.com/lieranderl/seedpipe/discussions).
- **What it is not.** seedpipe is not a download client: there is no disk cache, and a file larger than the cache streams through it. It has no built-in search or catalog (Lampa's parsers, Jackett or Prowlarr find torrents), no transcoding in the engine, and no BitTorrent v2 yet.

## Install

| Platform | How |
|---|---|
| macOS, Linux | `brew install lieranderl/seedpipe/seedpipe` |
| Windows | `scoop bucket add seedpipe https://github.com/lieranderl/scoop-seedpipe`, then `scoop install seedpipe` |
| Docker (amd64, arm64, arm/v7) | `ghcr.io/lieranderl/seedpipe`; see [Docker](docs/install.md#docker) |
| Android TV | `seedpipe-tv-X.Y.Z.apk` from the [latest release](https://github.com/lieranderl/seedpipe/releases/latest), sideloaded; see [Android TV](docs/install.md#android-tv) |
| Yandex station (YaOS) | `seedpipe-tv-X.Y.Z-yaos.apk` from the [latest release](https://github.com/lieranderl/seedpipe/releases/latest), installed through Я.Диалоги; see [Yandex stations](docs/android-tv.md#yandex-stations) |
| Linux (x86_64, aarch64, armv7, i686, riscv64), FreeBSD, Windows ARM64, Android command line | [Release archives](docs/install.md#release-archives): static binaries with checksums and build attestations |

To play MKV files in a desktop browser, install `seedpipe-hls` instead of `seedpipe` (same commands, other package name); see [Desktop browser playback with HLS](docs/install.md#desktop-browser-playback-with-hls). To run seedpipe in the background, `seedpipe service install -- --web-ui` sets up a systemd user unit or a launchd agent.

[Install](docs/install.md) covers all of these in full, with building from source and the optional build features (SOCKS5 proxy, an IP blocklist, mDNS).

## Run the daemon

`seedpipe serve` starts the daemon. Out of the box it listens on
`127.0.0.1:7373` and answers this computer only:

| Surface | Default | Turn it on or change it |
|---|---|---|
| REST API at `/api/v1`, reference at `/api/docs` | Always on | Nothing to enable; see [HTTP API](#http-api) |
| Playback links (`/stream`, `/playlist`) and `/metrics` | Always on | |
| Web console at `/ui` | Off | `--web-ui`, then open [http://127.0.0.1:7373/ui](http://127.0.0.1:7373/ui) |
| MKV playback in the console and for web apps | Off | `--web-hls`, with the [HLS package](docs/install.md#desktop-browser-playback-with-hls) |
| Management from other devices | Off (this computer only) | A token plus `--lan-control` and `--listen 0.0.0.0:7373`, or HTTPS |
| Library, resume marks and settings | Saved between runs | `--state-dir` moves them, `--no-state` turns saving off |

Without a token nothing asks you to sign in, because only this computer can
reach management. Set one (`SEEDPIPE_TOKEN` in the environment, or `--token`)
before you open the daemon to the network; the console and the API then ask
for it.

**Common `serve` options**

| Option | Default | What it does |
|---|---|---|
| `--web-ui` | off | The web console at `/ui` |
| `--web-hls` | off | MKV playback in the console and over the API (`seedpipe-hls` package) |
| `--listen IP:PORT` | `127.0.0.1:7373` | The HTTP address; `0.0.0.0:7373` makes it reachable from the LAN |
| `--token TOKEN`, `SEEDPIPE_TOKEN` | none | The shared secret for the API, the console and the client commands |
| `--lan-control` | off | Accept management from the LAN over plain HTTP (needs a token) |
| `--https-listen IP:PORT`, `--tls-self-signed` | off | An HTTPS listener, with your certificate (`--tls-cert`, `--tls-key`) or a self-signed one |
| `--cache SIZE` | `64MiB` (`32MiB` with `--profile tv`) | The RAM cache for torrent data |
| `--cache-burst SIZE\|off` | `256MiB` (`128MiB` with `--profile tv`) | How far the cache may grow while a stream downloads flat out, within the RAM free |
| `--profile desktop\|tv` | `desktop` | Smaller cache, fewer peers and one hashing thread for small devices |
| `--bt-port PORT` | picked automatically, then kept | The BitTorrent port to forward on your router |

For example, a daemon that phones and other computers on your network can use:

```bash
export SEEDPIPE_TOKEN="$(openssl rand -hex 16)"; echo "$SEEDPIPE_TOKEN"
seedpipe serve --web-ui --listen 0.0.0.0:7373 --lan-control
```

Every option can also come from an environment variable or from the config
file (`seedpipe config show` prints its path and where each setting comes
from). `seedpipe serve --help` lists them all, and the
[configuration table](docs/guide.md#configuration-and-lifecycle) in the user
guide gives each one's flag, variable and config key. The client commands
(`ls`, `add`, `play`, `status` and the rest) reach a daemon on another device
with `--server URL --token TOKEN`, plus `--allow-http` to send the token over
plain HTTP.

## Connect Lampa

You enter one address in Lampa and press **Allow** once; there is no token to
type.

1. In Lampa, open **Settings > Extensions > Add plugin** and enter the address
   of your seedpipe:

   | Seedpipe runs on | Plugin address |
   |---|---|
   | The same Android TV as Lampa | `http://127.0.0.1:7373/seedpipe.js` |
   | Another Android TV | `http://<tv-ip>:7373/seedpipe.js` (its **Phone** screen shows it) |
   | A computer or NAS | `http://<computer-ip>:7373/seedpipe.js` |

2. Select a torrent. Lampa asks for access and shows a two-digit number.
3. Select **Allow** where Seedpipe shows the same number: over Lampa on the same
   TV, in the TV app, in the web console, or with `seedpipe access NUMBER`.

On the TV, allowing also turns on the settings Lampa needs. For Lampa on another
device that includes **Control from network**, so do it only on a network you
trust. On a computer or NAS, start the daemon as above and add
`--cors-origin '*'`. The [Lampa guide](docs/lampa.md) has each case in full.

## Coming from TorrServer

- seedpipe has its own REST API and does not speak TorrServer's, so apps that call TorrServer directly do not work with it. Lampa works with seedpipe through the [Lampa plugin](docs/lampa.md) that seedpipe serves itself.
- The HTTP port is 7373 on desktop and in the TV app (the TV app moves to the first free port from 7374 to 7380 if 7373 is taken; its **Phone** screen shows the address), not TorrServer's 8090.
- The cache is RAM only, by design: there is no disk cache, FUSE or WebDAV, and no built-in search (Lampa's parsers, Jackett or Prowlarr find torrents).
- DLNA is there but off by default: the **DLNA for smart TVs** switch in the TV app, or `serve --dlna` on the command line.
- [seedpipe vs TorrServer](docs/vs-torrserver.md) has the benchmark and a feature-by-feature table.

## How it works

```
 player ──HTTP Range──▶ httpd ──reader position──▶ torrent actor ──requests──▶ peers
   ▲                      │                       (scheduler, peer table)        │
   └──── 64 KiB frames ◀── RAM piece cache (slab pool, hard cap) ◀──── blocks ───┘
```

seedpipe is a Rust workspace of small crates: `wire` (peer protocol), `discovery` (DHT, trackers, LSD), `sched` (a pure, I/O-free scheduler), `store` (the memory pool), `engine` (actors and peers), `httpd` (HTTP, API and console) and `persist-redb`. Some of the techniques:

- **Deadline scheduling.** Every reader has a position and a measured playback rate. Each wanted block gets a deadline, and requests go out in strict classes: *critical* (the next MiB), *urgent* (due within 3 s), *readahead*, then container index ranges. The readahead window adapts to the ratio of download rate to bitrate.
- **Seek handling.** A seek is handled before the response headers are sent. Requests that no reader wants are retracted or cancelled, and critical blocks go to the peer with the lowest estimated arrival time. Late blocks are duplicated to a second holder within a 5 % traffic budget.
- **Per-peer pipelining.** Request depth follows each peer's bandwidth-delay product, with slow start and the `reqq` the peer advertises. Peers that ignore `Cancel` get shallower pipelines, and useless peers are replaced while a stream plays.
- **A memory pool with a hard cap.** Pieces live in 64 KiB slabs carved from lazily mapped 4 MiB arenas. Payload never exceeds the cap plus one piece. Eviction protects each reader's window and the media's index, and works across torrents. Free slabs are decommitted after 5 s (`madvise` on Unix, `VirtualFree` on Windows), so idle memory returns to the system.
- **Zero-copy hot path.** A peer's block is read from the socket straight into its slab. Verified pieces are served to players and peers as `Bytes` slices, with no copy. A cache hit takes no locks.
- **Bounded everything.** Channels, queues, connections and per-peer memory all have fixed limits. Backpressure flows from a slow actor into TCP.
- **Safety by generation counters.** Every claim, request and hash result carries a piece generation, so a late write can never land in reused memory.

The scheduler and memory pool are checked by a deterministic swarm simulator run on many random seeds, loom model checks of the lock-free paths, Miri, fuzzing of the wire codecs, and fake-swarm integration tests. The full design is in [DESIGN.md](docs/DESIGN.md).

## HTTP API

The daemon exposes a REST API under `/api/v1`, described by an [OpenAPI spec](docs/openapi.yaml). A running daemon also serves an interactive reference with "Try it" at `/api/docs`. Responses are JSON, and errors are `application/problem+json`. The API is always on. From this computer it needs no token unless one is set; from other devices it needs the token and `--lan-control` or HTTPS (see [Run the daemon](#run-the-daemon)). Send the token as `Authorization: Bearer TOKEN`; drop that header when no token is set.

One call takes a link to a playable URL:

```bash
curl -s -H "Authorization: Bearer $SEEDPIPE_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"link":"magnet:?xt=urn:btih:…"}' \
  http://127.0.0.1:7373/api/v1/play
# → {"info_hash":"…","file_name":"Movie.mkv","url":"http://127.0.0.1:7373/stream/…","playlist":"http://127.0.0.1:7373/playlist/….m3u?…",
#    "expires_in_seconds":…,"resume_position_ms":…,"prebuffer":{…}}
```

The file starts warming at once; `"prebuffer_seconds"` takes a number of seconds or `"auto"`, the default, and `0` skips it.

| Area | Endpoints |
|---|---|
| Library | `GET/POST /api/v1/torrents`, `GET/PATCH/DELETE /api/v1/torrents/{ih}`, `GET /api/v1/torrents/{ih}/files` |
| Playback | `POST /api/v1/play`, `POST /api/v1/torrents/{ih}/playback` (signed links), `…/files/{file}/prebuffer`, `GET /api/v1/torrents/{ih}/files/{file}/info` |
| Streams | `GET /stream/{ih}/{file}`, `GET /stream/{ih}/{file}.vtt`, `GET /playlist/{ih}.m3u` |
| Resume | `GET /api/v1/resume`, `PUT/DELETE …/files/{file}/resume`, `PUT/DELETE …/files/{file}/watched` |
| Live state | `GET /api/v1/status`, `GET /api/v1/torrents/{ih}/status`, `GET /api/v1/events` (Server-Sent Events), `GET /api/v1/adds` |
| Settings | `GET/PUT /api/v1/settings`, `POST /api/v1/restart`, `POST /api/v1/shutdown` |
| Pairing | `POST /api/v1/pairing`, `POST /api/v1/pairing/redeem`, `POST /api/v1/access/ask`, `POST /api/v1/access/claim`, `GET /api/v1/access/requests`, `POST /api/v1/access/requests/{id}/allow`, `DELETE /api/v1/access/requests/{id}` |
| Monitoring | `GET /metrics` (Prometheus), `GET /healthz` |

Lists page with stable cursors, `.torrent` URLs from indexers such as Jackett and Prowlarr are fetched server-side, and `--cors-origin` opens the API to web apps. Every endpoint is documented in [HTTP API](docs/http-api.md).

## Usage

| Command | What it does |
|---|---|
| `stream` | Serve one torrent over HTTP for a player, then stop |
| `play` | Add if needed, pick the file, resume and start the player |
| `serve` | Run the daemon: library, REST API, playback, metrics, the web console and, with `--dlna`, DLNA for smart TVs |
| `add`, `edit`, `rm`, `ls` | Manage the library |
| `files`, `resume`, `info` | List files with resume marks, Continue watching, a torrent's contents |
| `playback` | Print a signed playback link or playlist |
| `status` | Live daemon, torrent and stream health, peers and cache (`--watch`), and a newer release when there is one |
| `pair` | Show a one-time code and QR code that sign a phone in |
| `access` | List apps asking for access, such as Lampa; allow or refuse one by its number |
| `doctor` | Check this machine and the daemon |
| `config`, `service`, `stop` | Show where settings come from, run as a service, stop the daemon |

`seedpipe --help` gives an overview, and `seedpipe <command> --help` lists a command's flags, defaults and environment variables. The [user guide](docs/guide.md) covers configuration files, TLS and tokens, and remote access through Tailscale, SSH or a reverse proxy.

**`.torrent` links.** An add or play may name an `http(s)` URL of a `.torrent` file, which the server downloads itself. By default it fetches only from public addresses, on every redirect too: links to loopback, the LAN (RFC 1918, IPv6 ULA), link-local addresses (cloud metadata included), CGNAT, multicast or reserved addresses fail with `502` `torrent-fetch-failed`, so a client cannot use the server to reach its local services. If your indexer (Jackett, Prowlarr) runs on the same host or the LAN, start `serve --fetch-private` (or set `"fetch_private": true` in the config file). Through `--proxy` the proxy resolves host names, so only addresses written in the link, and `localhost`, are refused there.

## Documentation

| Document | Contents |
|---|---|
| [Install](docs/install.md) | Package managers, Docker, the TV APK, release archives, desktop HLS, building from source, build features |
| [Features](docs/features.md) | The full feature list, by area |
| [User guide](docs/guide.md) | Commands, daemon, web console, configuration, services, TLS, remote access |
| [HTTP API](docs/http-api.md) | Endpoints, playback routes, errors, Prometheus metrics |
| [OpenAPI spec](docs/openapi.yaml) | The machine-readable API contract |
| [Android TV](docs/android-tv.md) | The TV app, and the standalone binary on Android |
| [Lampa plugin](docs/lampa.md) | Play torrents from search results: connect with one press, and start Seedpipe on the same Android TV if needed |
| [Browser extension](docs/browser-extension.md) | Sending magnet links and `.torrent` files from Chrome |
| [Monitoring](monitoring/README.md) | Prometheus config and Grafana dashboard |
| [Design](docs/DESIGN.md) | Architecture, scheduler, memory budget, lifecycle and test plan |
| [Releasing](docs/release.md) | Release pipeline, artefacts, signing and size gates |
| [Docker](docs/guide.md#docker) | The image, Docker Compose and `make image` |
| [DLNA for smart TVs](docs/guide.md#dlna-for-smart-tvs) | Playing the library on smart TVs, Kodi and VLC over DLNA |
| [Benchmark](docs/vs-torrserver.md) | seedpipe and TorrServer head to head on a Mac and an Android TV box, and a feature comparison |
| [Changelog](CHANGELOG.md) | What changed in each release |
| [Privacy](PRIVACY.md) | What seedpipe stores, and what third parties and the LAN see |
| [Security](SECURITY.md) | Supported versions, reporting a vulnerability, the security model |
| [Contributing](CONTRIBUTING.md) | Building, testing and the ground rules for changes |

In Russian: [README](README.ru.md), [Install](docs/install.ru.md), [Features](docs/features.ru.md), [User guide](docs/guide.ru.md), [HTTP API](docs/http-api.ru.md), [Android TV](docs/android-tv.ru.md), [Lampa plugin](docs/lampa.ru.md), [Browser extension](docs/browser-extension.ru.md), [Monitoring](monitoring/README.ru.md), [Desktop HLS worker](packaging/hls/README.ru.md).

## Contributing

Bug reports, measurements from new devices and pull requests are welcome. Questions, ideas and reports of the devices you run seedpipe on go to [Discussions](https://github.com/lieranderl/seedpipe/discussions). [CONTRIBUTING.md](CONTRIBUTING.md) covers the build, the test suites (unit, deterministic simulation, loom, Miri and fuzzing) and the ground rules. Report security issues privately as described in [SECURITY.md](SECURITY.md).

## Support the project

seedpipe is free and stays free: donations pay for development time and test devices, and buy no features or perks.

[![ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/Y7A52CL4UC) [![Donate with ЮMoney](docs/images/donate/yoomoney.svg)](https://yoomoney.ru/fundraise/1M7MNPHO2G2.261217)

ЮMoney takes Russian bank cards and ЮMoney wallets, in roubles; Ko-fi does not take Russian cards.

| Asset | Network | Address |
|---|---|---|
| USDT, USDC | Solana | `CFb94YWnQLfRtDMFprseatHeCNHxKzPQcFzziQ9Yd6se` |
| USDT, USDC | Ethereum | `0x53ff3d4ec99d3dd22a46a2a6797dac601a4b2396` |
| USDT | TRON | `TL1VDkXFweLqYnERmuaAq8LMmrisUoevXD` |
| BTC | Bitcoin | `bc1p22u2ntqevxjys6ppfu90qfgdc0d70sxhprc97syggrl3z2vq7mksaketht` |

| USDT, USDC · Solana | USDT, USDC · Ethereum | USDT · TRON | BTC · Bitcoin |
|:---:|:---:|:---:|:---:|
| <img src="docs/images/donate/usd-solana.png" width="170" alt="QR code of the address on Solana"> | <img src="docs/images/donate/usd-ethereum.png" width="170" alt="QR code of the address on Ethereum"> | <img src="docs/images/donate/usdt-tron.png" width="170" alt="QR code of the address on TRON"> | <img src="docs/images/donate/btc.png" width="170" alt="QR code of the address on Bitcoin"> |

Send each asset only on the network listed for its address: a transfer on another network is lost.

## Legal

seedpipe is a general-purpose BitTorrent client and HTTP streaming server. It ships with no content, indexes or search, runs no tracker (it asks a built-in list of public ones for peers), and the project does not host or link to any media. You are responsible for complying with copyright and other laws where you use it: only download and share content you have the right to. While streaming, seedpipe uploads pieces to other peers, as BitTorrent always does, which shows your IP address to the swarm. Lampa, TorrServer, VLC and other product names are trademarks of their owners; seedpipe is not affiliated with or endorsed by them.

## Privacy

The developers collect nothing: seedpipe has no accounts, analytics, telemetry or crash reports. A few minutes after it starts and then once a day, the daemon (and the engine in the TV app) asks GitHub for the latest release's version number, so the console and the TV can say when a newer one is out; GitHub sees your IP address and the seedpipe version, nothing is downloaded or installed, and `--no-update-check` or the **Check for updates** setting turns it off. Your library, settings and viewing history stay on your device. It does contact third parties as a BitTorrent client must (peers, trackers, the DHT and its bootstrap routers, your router for port mapping, your LAN for local discovery, and poster image hosts), and the TV app's web console listens on the LAN by default. The DLNA server, when you turn it on, shows the library's titles and Continue watching to every device on the LAN. [PRIVACY.md](PRIVACY.md) lists each of these, what they see, how to turn them off and how to delete your data.

## License

seedpipe is licensed under the [Apache License, Version 2.0](LICENSE); see also [NOTICE](NOTICE). It includes modified copies of librqbit-bencode and librqbit-dualstack-sockets (Apache-2.0). The web console bundles [Lucide](https://lucide.dev) icons (ISC) and [Datastar](https://data-star.dev), [DaisyUI](https://daisyui.com) and [Tailwind CSS](https://tailwindcss.com) output (MIT); their license texts are in [`crates/httpd/src/web_ui/assets`](crates/httpd/src/web_ui/assets). Release archives, the Docker image and the TV app also carry `THIRD-PARTY-LICENSES.txt`, the licenses and copyright notices of every Rust crate and asset built into them (`make licenses` writes it; see [docs/release.md](docs/release.md)). Contributions are accepted under the same license (see [CONTRIBUTING.md](CONTRIBUTING.md)).
