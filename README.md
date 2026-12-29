<p align="center">
  <img src="docs/seedpipe-icon.svg" alt="Seedpipe engine logo" width="96" height="96">
</p>

<h1 align="center">TorrServer-RUST</h1>

<p align="center"><strong>Native Rust torrent streaming server with a TorrServer-compatible API for Lampa and external media players.</strong></p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue" alt="Apache-2.0"></a>
  <img src="https://img.shields.io/badge/Rust-1.95%2B-orange" alt="Rust 1.95 or newer">
  <a href="https://github.com/ARST113/TorrServer-RUST/actions/workflows/ci.yml"><img src="https://github.com/ARST113/TorrServer-RUST/actions/workflows/ci.yml/badge.svg?branch=main" alt="Fork CI"></a>
</p>

<p align="center"><strong>English</strong> | <a href="README.ru.md">Русский</a></p>

**TorrServer-RUST** is a fork of [Seedpipe](https://github.com/lieranderl/seedpipe) focused on native TorrServer protocol compatibility. It retains Seedpipe's Rust streaming engine and adds an HTTP compatibility interface so existing clients such as Lampa can connect through their standard TorrServer settings.

This is not a port of the original Go [TorrServer](https://github.com/YouROK/TorrServer), nor an official replacement for it. It is an independent fork of Seedpipe. The executable and original REST API still use the name `seedpipe`.

## What this fork adds

- **Native TorrServer-compatible HTTP API** at `/torrserver`, implemented in Rust in the existing Axum HTTP server. No Python proxy or sidecar is needed.
- Compatibility routes for connection checks, torrent registration and listing, settings reads, viewing state, cache information, preloading, streaming with HTTP Range requests, and HTTP speed tests.
- Lampa card metadata support and prebuffer statistics derived from the native engine, not simulated progress.
- Separate HTTP Basic username/password for the compatibility interface; the native API and its authentication remain independent.
- Ordinary connection using the server address, username and password. No separate player key or mandatory preload.
- Automatic temporary, single-file playback URLs for media players that do not forward Basic headers; [Lampa bridge](compat/lampa-simple-basic.js) when needed.

The main branch contains the merged [native compatibility implementation (PR #1)](https://github.com/ARST113/TorrServer-RUST/pull/1) and [ordinary Basic login (PR #2)](https://github.com/ARST113/TorrServer-RUST/pull/2). We target the standard Lampa workflow; full Go TorrServer API parity and universal device compatibility are not claimed.

## Engine features inherited from Seedpipe

- Stream BitTorrent v1 magnet links and torrent files while downloading; seek through HTTP byte ranges.
- RAM-only media cache with configurable limits, adaptive read-ahead and deadline-based scheduling.
- TCP/uTP, DHT, trackers, PEX and peer management.
- Native REST API, web console, library, resume positions, playlists and subtitles.
- Optional DLNA server, built-in Lampa plugin and an Android TV application in the upstream source tree.
- Cross-platform Rust workspace targeting Linux, Windows, macOS and other supported Seedpipe platforms. Device-specific testing of the fork is still limited.

<p align="center">
  <img src="docs/images/console-library.jpg" alt="Inherited Seedpipe library and web console" width="49%">
  <img src="docs/images/console-player.jpg" alt="Inherited Seedpipe player and live statistics" width="49%">
</p>
<p align="center"><sub>Seedpipe interface screenshots inherited from upstream; films and posters © Blender Foundation, CC BY.</sub></p>

## Install with one command (Debian / Ubuntu)

```bash
curl -fsSL https://raw.githubusercontent.com/ARST113/TorrServer-RUST/main/install.sh -o install-torrserver-rust.sh && sudo bash install-torrserver-rust.sh
```

The [installer](install.sh) installs build prerequisites, builds this fork from source, creates a dedicated autostarting `torrserver-rust.service`, generates credentials and checks the local API. It prints the address, username and password on success. Re-running preserves the credentials and library; omit `sudo` when already root. Source compilation may take several minutes or longer on a small VPS.

Default listener: `127.0.0.1:7373`. For remote clients configure trusted HTTPS separately. The installer does not open ports or change firewall/proxy settings. Options include `--port 8091`, `--jobs 2`, and `--dry-run` (preview only).

## Manual build and run

The fork currently has no separate published release binaries. Build the default branch from source with Rust 1.95 or newer and the [required platform build tools](docs/install.md#from-source):

```bash
git clone https://github.com/ARST113/TorrServer-RUST.git
cd TorrServer-RUST
cargo build --locked --release -p seedpipe
./target/release/seedpipe --version
./target/release/seedpipe serve --web-ui
```

On Windows use `target\release\seedpipe.exe`. The console is available at `http://127.0.0.1:7373/ui` by default.

For remote use, follow the [daemon configuration guide](docs/guide.md) and enable HTTPS with a certificate trusted by your playback devices. Do not expose an unauthenticated management API to the public internet.

**Note:** the Homebrew, Scoop, Docker and Android APK links in inherited installation documentation refer to original Seedpipe builds, not necessarily this fork or its compatibility API. For the native adapter, build this repository or use a verifiably fork-specific build.

## Connect Lampa

Enter the server address (ending in `/torrserver`), username and password printed by the installer in Lampa's standard TorrServer settings. Use HTTPS for remote clients. Additional daemon configuration is an administrator task, not a Lampa user setting.

Preloading is optional; no separate player key is required. If a Lampa version does not forward Basic headers to its external player, include the [bridge](compat/lampa-simple-basic.js) once in the Lampa integration. No additional user settings are required. The server automatically issues temporary single-file URLs. See the [API guide](docs/torrserver.md) for manual installation and limitations.

The original Seedpipe Lampa plugin at `/seedpipe.js` remains available.

## Compatibility surface

| Endpoint relative to `/torrserver` | Purpose |
| --- | --- |
| `/`, `/echo` | Server discovery |
| `/settings` | Compatible settings reads |
| `/torrents` | Add, get, list, remove and release operations |
| `/viewed`, `/cache` | Supported viewing and cache operations |
| `/stream` | Preload, statistics and Range-based playback |
| `/play/<hash>/<id>` | Single-file playback with Basic or a temporary URL, no mandatory preload |
| `/download/<size>` | HTTP throughput test, not swarm throughput |

The original `/api/v1` endpoints remain available. Full documentation: [TorrServer compatibility scope](docs/torrserver.md) and [REST API](docs/http-api.md).

## Documentation and status

- [Compatibility configuration and limitations](docs/torrserver.md)
- [Feature reference](docs/features.md) and [user guide](docs/guide.md)
- [Installation and optional components](docs/install.md) (upstream packaging links)
- [Engine design](docs/DESIGN.md) and [OpenAPI specification](docs/openapi.yaml)
- [Upstream benchmark methodology](docs/vs-torrserver.md): original Seedpipe measurements, not new fork-specific benchmarks.
- [Open issues](https://github.com/ARST113/TorrServer-RUST/issues) and [pull requests](https://github.com/ARST113/TorrServer-RUST/pulls)

This project does not provide content, a built-in torrent search index or transcoding in the streaming engine. Performance depends on the swarm, network, media bitrate and configuration. Use content you are authorized to access.

## Credits and license

TorrServer-RUST builds on [Seedpipe by lieranderl and its contributors](https://github.com/lieranderl/seedpipe), with native compatibility work maintained in this fork. The original Go TorrServer is maintained separately by its own authors and is referenced for protocol compatibility.

Licensed under [Apache License 2.0](LICENSE). Original copyright and third-party notices remain in [NOTICE](NOTICE) and the inherited source tree. For upstream documentation and releases, see the [original Seedpipe repository](https://github.com/lieranderl/seedpipe).
