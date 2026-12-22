# Features

**English** · [Русский](features.ru.md)

Everything seedpipe does, by area. The [README](../README.md) has the short list.

**Streaming**

- HTTP `Range` streaming with `206 Partial Content`, ETags and `HEAD` answered without touching the swarm.
- M3U/M3U8 playlists for a whole torrent, with subtitles for VLC.
- Sidecar subtitles (SRT, WebVTT, ASS/SSA) are found by name and language, and SRT is served as WebVTT with legacy code pages detected.
- **Stream health.** Before playback, seedpipe buffers just long enough for the connection (Auto: a few seconds when the swarm is faster than the video, up to 30 when it is slower) and compares the bitrate the file needs with the rate the swarm delivers. While a file plays, each stream is reported as `ok`, `marginal` or `too slow`.
- Container and duration are read from bytes already in memory.
- **Seek index first.** The index a player reads to seek (an MKV's Cues, an MP4's `moov`, even at the end of the file) is fetched right after the first bytes, alongside the start of the video, and kept while the file plays, so a player that reads it at open does not wait on a cold seek there.
- **Fast seeders first.** While a stream needs throughput, peers far slower than the best are replaced by fresh connections to seeders and peers that were fast before, and blocks at the reader's position go to fast peers.
- **Cache burst.** While a stream downloads flat out, the RAM cache grows above its size (up to 256 MiB on desktop, 128 MiB on the TV), only within memory the system has free, so slower peers have time to help. It also grows for a video that plays at its own pace while the peers could send faster, up to about 20 s of video ahead, so a swarm that stalls for a while does not reach the screen. It shrinks back about 10 s after, or at once when memory gets tight. `--cache-burst off`, 0 in the web console's engine settings, or the TV app's **Grow the cache while downloading** turns it off.

**Library and resume**

- A persistent library with categories, titles and posters, stored in an embedded database (redb).
- Resume points and watched marks shared across the CLI, web console, TV app and Lampa.
- Continue watching and next episode.
- The engine sleeps when idle and keeps paused players warm with their best peers.

**Web console** (`--web-ui`)

- Add, sort and search torrents.
- Live per-stream statistics.
- Engine settings, applied at once or with an in-place restart.
- In-browser playback of MP4 and WebM, with **Play all** for a series (one file after another, from where you left off), plus optional [desktop HLS playback](install.md#desktop-browser-playback-with-hls) for supported MKV files.
- Phone sign-in by QR code.
- A notice when a newer seedpipe release is out (the daemon asks GitHub once a day; `--no-update-check` turns it off).

**Security**

- Management is loopback-only by default; the token travels in a header, and wrong token guesses from other devices or from cross-site web pages are limited to about one a second.
- Players get signed, expiring links, never the token.
- One-time pairing codes for phones and TVs.
- Apps such as Lampa ask for access instead of the token: allowed with one press on the TV, in the web console or with `seedpipe access`.
- DNS-rebinding and cross-site request guards.
- Self-signed TLS with a pinnable fingerprint, and a Content Security Policy on every page.
- Server-side `.torrent` downloads reach only public addresses unless `--fetch-private` is given.

**Networking**

- TCP and uTP, IPv4 and IPv6 dual-stack, the Fast extension (BEP 6) and magnet metadata exchange (BEP 9/10).
- DHT with a persisted routing table, HTTP and UDP trackers (a torrent's own and, unless it is private, a built-in list of public ones), PEX, Local Service Discovery.
- UPnP and NAT-PMP/PCP port mapping, and an outbound-only mode when no port can be opened.
- Download and upload rate limits applied live.
- Smart-ban for peers that send corrupt data.
- Private torrents (BEP 27) stay off the DHT, PEX and LSD.
- Protocol encryption (MSE/PE), preferred by default with a plaintext fallback.
- Opt-in build features: SOCKS5 proxy, interface binding for VPNs, an IP blocklist, and mDNS.

**Observability**

- Prometheus `/metrics` covering peers, the scheduler, the cache, stream health, HTTP and the host, on every platform including the TV.
- A ready-made [Grafana dashboard](../monitoring/README.md).
- `seedpipe status --watch` and `seedpipe doctor` for live state and diagnostics.

**Integrations**

- An **Android TV app** with the engine built in: one APK, no separate server. It shows a notification when a newer release is out, and installs it from **Settings > About** once you confirm.
- A **[Lampa](lampa.md) plugin** served by seedpipe itself, which plays Lampa's search results through seedpipe. It connects with one press, and on the same Android TV it starts a stopped engine.
- A **[Chrome extension](browser-extension.md)** that adds and plays magnet links and `.torrent` files from any page.
- A **[DLNA media server](guide.md#dlna-for-smart-tvs)**, off by default, that smart TVs (Samsung, LG, Sony and others), Kodi and VLC can browse and play from with nothing installed; so far it has been tried by hand on a Samsung Tizen TV and a Mi TV box. The TV app has it as a switch (**DLNA for smart TVs**); the command line has it as `serve --dlna`, in every release build.
- Runs as a service: systemd, launchd or Windows (NSSM).
- Interface languages: the TV app, web console, API errors, Lampa plugin and Chrome extension come in English, Russian, Ukrainian, Belarusian, French and Simplified Chinese.
