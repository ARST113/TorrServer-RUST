# seedpipe Core Design (CLI-first)

Status: core design v1, accepted 2026-11-27. Not everything here is built; §1.1 lists what is implemented, partial or planned. Crates use neutral names (`seedpipe-types`, `seedpipe-sched`, ...); the binary is `seedpipe` and environment variables use the `SEEDPIPE_` prefix.

## 1. Goal and priorities

seedpipe turns media files inside torrents (magnet, `.torrent`, info-hash) into HTTP/HTTPS byte-range streams. Players must be able to start and seek in them, and the RAM cache is bounded. Priorities, in order:

1. **Speed:** time to first byte (TTFB), seek latency, sequential throughput.
2. **RAM:** a hard cap, low idle use, memory returned to the OS.
3. **Stability:** no stalls, survives network changes, no crashes, correct bytes only.

The core is CLI-first. Transcoding, a disk cache and ACME come later as modules behind the seams in §11. The web console, persistence, protocol encryption and the DLNA server have since been added as cargo features or, for persistence, the `persist-redb` module (§1.1).

**Base design.** This document starts from the chosen base design: a minimal modular core with one actor per torrent, a pure block-level deadline scheduler, admission budgeting and zero-copy serving. It adds the agreed grafts:

- From the stability design: generation counters, the watchdog ladder, NetMonitor and the socket supervisor, sub-piece slab reservation, lint gates, and HEAD answered from metadata.
- From the speed design: BDP-sized pipelines, eta-spread critical push, the duplicate token bucket, emergency headroom, probers with pinning, a time-based hot list, keep-warm, and happy-eyeballs dialing.

It also fixes every flaw found in that base design.

### 1.1 Implementation status

This document is the design, and parts of it are not built yet. Each mechanism below is **implemented** (in the code and exercised by tests), **partial** (some of what is described exists) or **planned** (described here, absent from the code). The tables in §2 and §11 carry the same column. Where a section disagrees with this table, the table is right. Checked against the tree on 2026-12-02.

| Mechanism | Section | Status | What exists |
|---|---|---|---|
| Actor per torrent, pure synchronous scheduler, generation counters | §2, §5, §6 | implemented | `engine/src/actor.rs`, `crates/sched` |
| Incremental hashing and the hash pool | §2, §7 | implemented | `engine/src/hash.rs`, `sched/src/hash.rs` |
| Slab pool, hot free list, decommit and arena unmap | §6 | implemented | Unix: mmap arenas, `MADV_DONTNEED`/`MADV_FREE_REUSABLE`. Windows: `VirtualAlloc` arenas, `VirtualFree(MEM_DECOMMIT)` and a recommit before reuse (built and tested by CI only). Elsewhere decommit is off: free slabs stay hot and are not counted as decommitted (`store/src/mem.rs`, `PoolConfig::decommit`). |
| Cache burst: the cap grows while a reader is download-bound, or while a player-paced reader's readahead is clamped by the cap and the swarm supplies more than it plays, within the platform's memory allowance | §6 | implemented | `sched/src/burst.rs` (the policy, shared with the simulator), `engine/src/burst.rs` (one controller per process over the slab pool, `Engine::set_burst_allowance`), `store/src/pool.rs` (cap and charge in one atomic, `lower_cap`), `bin/seedpipe/src/host.rs` (desktop allowance every 5 s), `android/tv` `CacheBurst` (TV allowance from `ActivityManager`). Tested in the simulator (`sim_hol_desktop_burst`, `sim_hol_tv_burst`, `sim_burst_shrink`, `sim_paced_tv_bursty`) and by unit tests; measured on a real swarm on a Mac and with the command-line build on the RT-G2 ([benchmark](vs-torrserver.md)); not yet run in the TV app. |
| Actor supervisor (restart after a panic; a fourth panic within a minute fails the torrent) | §2, §10 | implemented | `engine/src/supervisor.rs`, `seedpipe_actor_panics_total`, `engine/tests/supervisor.rs`. Nothing makes a restart fail CI. |
| Runtime watchdog thread (heartbeat, `last_turn`) | §5 | planned | No such thread. |
| Stream watchdog ladder (1, 3, 10 s, stall timeout without progress, hard limit) | §10 | implemented | `sched/src/ladder.rs`; failures counted by cause in `seedpipe_stream_stall_failures_total` |
| NetMonitor | §10 | implemented | `engine/src/network.rs`: route check every 5 s, peer-loss signal, DHT reboot; the interface address set every 30 s (`network-interface`). A route or address change re-announces every torrent to its trackers and the DHT at once. `Engine::notify_network_changed` does all of it for a host that knows first. |
| Socket supervisor | §10 | partial | Supervises the TCP listener and uTP socket (`wire/src/supervisor.rs`). The DHT binds and recovers its own socket. |
| Dual-stack peer listener | §10 | implemented | `wire/src/net.rs`: on `[::]`, TCP binds IPv4 and IPv6-only sockets on one port, and uTP one dual-stack socket (IPv4 only where that fails). |
| Peer port fallback and the kept automatic port | §10 | implemented | `engine/src/listen.rs`. A fixed port that cannot be bound falls back to a free one (`bt_port_error` says why); the automatic port is saved in the store (`bt_port_auto_v1`) and reused while free. |
| Outbound-only fallback when no peer port can be bound | §10 | implemented | See §10. Reported as `bt_port_error` with running port 0 (API, web console and TV Settings) and `seedpipe_bt_listening 0`. |
| Global upload and download rate limits | §7 | implemented | `engine/src/rate.rs`: one token bucket per direction for piece payload, changed at runtime from the settings API and web console; critical-range blocks borrow up to one second ahead. `engine/tests/rate_limits.rs`. |
| IP blocklist (`blocklist` feature, off by default) | §7 | implemented | `discovery/src/blocklist.rs` (P2P, DAT and CIDR lines, sorted merged ranges, binary search), `engine/src/blocklist.rs` (read on first use, applied to candidates, every outbound dial through a vetting transport, and inbound connections), `seedpipe_blocked_peers_total`. `engine/tests/blocklist.rs`. |
| Dial patience: probe a fresh address while others wait, wait long when none do | §10 | implemented | `wire/src/transport.rs` (`Patience::Probe`, `Full`, `Long`; `Long` resends the uTP SYN every second), `engine/src/lib.rs` (`dial_waiting`, `dial_patience`, `SCARCE_BACKOFF`, `SCARCE_TRIES`), `PeerBook::record_failure_within`. `engine/tests/regression_redial.rs`, `wire/tests/transport.rs`. |
| Dial order by source, dial outcomes by source | §10 | implemented | `discovery/src/peer_book.rs` (`Origin`, `CLASS_STRIDE`, `PeerBook::add_from`); `PeerSource::origin`; the PEX 0x10 flag in `engine/src/peer.rs` (`PEX_REACHABLE`). `TorrentCounters::dial_origins`, `dial_sources` in the torrent status. `discovery/tests/sources.rs`, `engine/tests/swarm.rs`. |
| Peer scoring and replacement (`DropReason::Replaced`), dial burst for a starving reader | §8, §10 | implemented | `sched/src/score.rs`; the actor's `room_for_peer`, `Burst` and `sync_peer_cap`, and the connector's replacement dials (`engine/src/actor.rs`, `engine/src/lib.rs`). |
| Keep-warm | §8, §10 | partial | A paused player keeps its torrent warm for `keep_warm` (5 min, `--keep-warm`, 0 = off) with its 8 best peers, and its critical piece survives the sleep if it is verified by then (`engine/src/actor.rs`, `sched::Scheduler::suspend`). A partly downloaded critical piece is dropped at sleep. No Warm-keep trickle requests. |
| Idle-sleep inhibition while streaming (desktop `serve`) | §10 | implemented | `bin/seedpipe/src/awake.rs`: a macOS power assertion or a Windows idle-timer reset while a stream reads, checked every 20 s; `--no-keep-awake` turns it off. Linux: none (documented `systemd-inhibit`). The Windows path is built and tested by CI only. |
| Idle unload of loaded torrents | §11.1 | implemented | With persistence, a loaded torrent asleep for `EngineConfig::idle_unload` (30 min by default; `serve --idle-unload` in minutes, 0 never) with no stream or prebuffer open goes back to its stored record, freeing its actor, scheduler, piece table and peers; its next use loads it (`engine/src/persist.rs`). Without persistence, loaded torrents stay until removed. |
| Smart-ban | §7 | implemented | `engine/src/smartban.rs`: block digests of failed pieces compared with the verified copy. Bans (`engine/src/banlist.rs`) cover the listen address of a peer we dialled, and the IP of one that dialled us or of 3 banned listen addresses. |
| Choking | §7 | partial | `engine/src/choke.rs`: 4 regular slots for the interested peers that sent us the most, rechoked every 10 s, plus 1 optimistic slot rotated every 30 s. While seeding nobody sends us payload, so every candidate ties and the regular slots keep their holders; ranking by our upload rate to them is not built. |
| Discovery: DHT, HTTP and UDP trackers, manual peers, known peers | §7, §10 | implemented | `crates/discovery`; private torrents (BEP 27) skip the DHT. With persistence, the DHT keeps its node id and up to 256 routing-table nodes per address family across restarts (saved every 5 min when they changed, and at shutdown), and a rebind keeps its nodes. |
| PEX and the BEP 10 session | §7 | implemented | Every peer session sends our extended handshake (`m` with ut_metadata and ut_pex, `metadata_size`, `p`, `reqq`, `v`). Peers named over ut_pex are vetted like discovered ones (no loopback or link-local unless a source is configured) and dialed, during the metadata fetch and after it. Each peer that offered ut_pex gets PEX about the others we can name (outbound peers, and inbound ones that sent `p`; first after 2 s, then every 60 s, at most 50 added and 50 dropped). A later extended handshake changes only the keys it names, and an id of 0 turns that extension off (BEP 10). The peer's `reqq` caps our request depth to it, also when a later handshake changes it; a have state that arrives before its handshake waits up to 500 ms for it. The info dictionary is served over ut_metadata (BEP 9). A private torrent (BEP 27) offers no ut_pex and ignores PEX, but still serves its info dictionary to connected peers, which BEP 27 does not restrict (`engine/src/ext.rs`). |
| LSD | §3, §7 | implemented | `discovery/src/lsd.rs`: BEP 14 on one engine-wide socket (IPv4 and site-local IPv6 groups), started with the first public torrent's discovery while the listener is reachable; never for private torrents. On Android Wi-Fi announces are received only under a `MulticastLock`, which the TV app's service holds while it runs (`CHANGE_WIFI_MULTICAST_STATE`); the standalone Android binary holds none. |
| UPnP port mapping | §7 | implemented | `engine/src/upnp.rs`, an in-house IGD client: an SSDP search, then TCP and uTP (UDP) leases of an hour on every gateway that answers, renewed every 30 min and removed on shutdown. On in both profiles. Starts with the first torrent that looks for swarm peers. |
| NAT-PMP and PCP port mapping | §7 | implemented | `engine/src/portmap.rs`: PCP MAP first, NAT-PMP when the gateway answers in its format; TCP and UDP, 2 h leases renewed at half time and on network changes, deleted on shutdown (best effort). The gateway comes from `/proc/net/route` on Linux and Android, else it is guessed as the first host of the local private subnet. On in every profile; starts with UPnP. |
| Egress control: SOCKS5 proxy, bound interface or address, kill switch | §7, §10 | implemented | `proxy` cargo feature, off by default (`wire/src/egress.rs`, `engine/src/egress.rs`, `TrackerClients::new_via`). Peer dials, the listener, uTP, trackers and the DHT use only the configured path, or fail; LSD and port mapping are off with it. A SOCKS5 proxy carries TCP peers and HTTP(S) trackers only (no listener, uTP, UDP trackers or DHT). Interface binding is not supported on Windows; tracker DNS bypasses a bound interface or address. |
| Sidecar subtitles (SRT/WebVTT/ASS/SSA matched by name; SRT and WebVTT served as WebVTT) | §9, §11 | implemented | `httpd/src/subtitles.rs`: listed per video in the files listing, `GET /stream/{ih}/{file}.vtt`, `#EXTVLCOPT:sub-file` in the M3U, links in the console's files dialog and detail page, `<track>`s in its in-browser player. The TV hands them to MX Player, Just Player and VLC (Java, not compiled in CI). ASS/SSA are passed as they are, not converted; no embedded (in-container) subtitles. |
| Web console player and detail page | §11 | implemented | `httpd/src/web_ui`: `/ui/torrents/{ih}` (state in words, files with signed stream and subtitle links, magnet; no JavaScript needed) and `/ui/torrents/{ih}/watch` (HTML5 `<video>`/`<audio>` for MP4, WebM, Ogg and common audio, not QuickTime, same-origin under `media-src 'self'`, WebVTT tracks, resumes at the mark). An optional desktop GStreamer companion serves H.264 and HEVC MKV as HLS, converting only AC-3, E-AC-3 and supported DTS audio to AAC. Seedpipe reuses its Range reader over a private loopback listener and records the browser’s movie position. Other formats play in an app from the stream link. Library sort (`?sort=newest/name/size`), accent- and separator-folding word search (also `?q=` in the API; the browser's NFD fold is checked against the server's table), keyed card patches and one delegated click handler (`assets/console.js`). Static assets are gzipped at build time (`httpd/build.rs`); the API reference is the standalone `/api/docs` page (next row), which the console links to (`/ui/api` redirects there). |
| API docs page with Try it | §11 | implemented | `httpd/src/api_docs` (cargo feature `api-docs`, on by default in `bin/seedpipe`, the TV build included): `GET /api/docs` is rendered from `docs/openapi.yaml` at build time (`render.rs`, run by `build.rs`; no YAML parser in the binary) with one Try-it form per operation (the build fails otherwise), and served gzipped with an ETag like `try.js` and `docs.css` (about 4 KB gzipped together). Works without the console. Admission and the token's handling are below in §11. |
| Sticky watched state | §11.1 | implemented | `TorrentRecord::watched`, record v6 (`modules/persist-redb`); `PUT/DELETE .../watched`; shown by the CLI, console and TV. |
| Container probers | §3, §8 | partial | Duration, MKV/WebM and MP4/MOV (`engine/src/probe.rs`, `container.rs`), and one index range: the MKV Cues the first SeekHead lists, or the MP4 `moov` (after `mdat` too), at most 8 MiB. No `probe` crate, no AVI or TS, no bitrate from the index. Both probers are fuzzed (`fuzz/fuzz_targets/container.rs`). The scheduler pins head, index and tail ranges and fetches the index alongside the urgent window. |
| Module seams `Transport`, `PeerSource`, `MetaStore`, `Authenticator` | §11 | partial | Traits in core. `PeerSource`, `MetaStore` and `Authenticator` are in use. The blocklist wraps the dial transports. Every accepted connection passes through its transport's `Transport::wrap_inbound` (`Dialer::wrap_inbound`; the core transports pass it through unchanged). MSE runs after that, between the transport and the handshake (`wire/src/encryption.rs`), because both directions need the torrent's info hash, which `Transport` does not carry. |
| MSE/PE protocol encryption (`mse` feature, in the default and TV builds; policy `prefer`) | §11 | partial | `wire/src/mse.rs` (768-bit DH with a 12-limb Montgomery modexp, RC4, SHA-1 from the existing wrapper; no new crypto dependency), `wire/src/encryption.rs` (`off`/`prefer`/`require`: outbound with plaintext redial, inbound detection by the first 20 bytes; a peer known to take only plaintext is redialled without the MSE attempt, §10). Tests: known-answer DH and RC4 vectors, both sides over a pipe, `engine/tests/encryption.rs`. Run by hand against anacrolix/torrent v1.59.1 and TorrServer's fork of it (v1.2.34), both directions, and against public swarms, where about 7% of the peers that completed a handshake took only encrypted ones; CI has no such run. An outbound exchange gives up after 4 s. It runs beside the `Transport` seam rather than inside it (row above). Without the feature, `require` refuses every peer rather than fall back to plaintext. |
| Module seams `ColdSource`, `MediaProbe`, `HttpModule`, `EventSink` | §11 | planned | No such traits. The web console is a cargo feature of `httpd`, not a module. |
| The engine API sketched in §4 | §4 | partial | The real facade differs (`Engine::start(EngineConfig)`, no `Modules`, no `events()`); see `engine/src/lib.rs`. |
| `seedpipe bench` | §11, §13.6 | planned | A/B runs use `bench/ab.sh`. |
| `seedpipe doctor` | §11 | partial | Checks this machine with the settings serve would take from the environment, config file and the settings saved from the web console (read from the store, or from the local daemon while it holds the store): HTTP and BitTorrent port bind, state directory writable and its free space (Unix), the open-file limit against the peer target, the cache against available memory (where the host reports it), and DHT, UPnP, NAT-PMP/PCP and LSD as the profile, config file, saved settings and egress option leave them; and any size, port, peer target, timeout or rate limit (an environment value included) that serve would refuse, as `config show` also reports; and the daemon the client reaches: reachability, token, version and state free space (from `/metrics`), persistence and `bt_port_error`. Exits 1 on a failed check; `--json`. Not checked: UPnP reachability, the cap-vs-piece rule, free space on Windows, and launch flags given to serve itself. |
| Desktop lifecycle: in-place engine restart, `seedpipe stop`, `seedpipe service` | §11 | implemented | `bin/seedpipe/src/daemon.rs` (the restart loop and the shutdown hook), `service.rs` (systemd user unit, launchd agent, a printed systemd system unit), `tests/service_cli.rs` with stand-in managers. Windows has documented NSSM steps only. The TV app's service lifecycle is the next row. |
| TV service lifecycle: sticky foreground service, boot start, memory pressure | §10, §11 | partial | `android/tv` (Java, compiled only in the APK job; not run on a device in CI): `SeedpipeService` returns `START_STICKY` (a refused background foreground start stops it with a message instead), `BootReceiver` starts it on `BOOT_COMPLETED` and `MY_PACKAGE_REPLACED` when Settings > Start with the device is on (the default). `onTrimMemory` evicts half (running low, background) or all (critical, complete) of the unprotected cache through `trimNative` (`Server::trim`, `SlabPool::evict_coldest`); `UI_HIDDEN`, sent when the player opens, trims nothing. Android 14+ (API 34) delivers none of those levels to a foreground-service process and never calls `onLowMemory`, so each status poll also reads `ActivityManager.MemoryInfo` and trims half within 1.5× the low-memory threshold, all at or below it, at most every 30 s. The service polls `GET /api/v1/status` for as long as it runs (`StreamWatch`): every 30 s while nothing streams, and every 5 s while any stream is open, whoever opened it (the TV library, Lampa, the phone console or another LAN player), and for 3 polls after; opening a player from the library hurries the next poll. When the poll falls back to the idle cadence, a "too slow" text goes back to ready. The same poll sizes the cache burst (§6.4) through `burstAllowanceNative` (`CacheBurst`): none on a low-RAM device or one under 2 GiB, while `MemoryInfo.lowMemory`, or within 60 s of any trim (a trim level that asks for memory or the self-trim); a burst starts only with 1 GiB available above the low-memory threshold, grows by at most 32 MiB per poll up to 128 MiB above the cache, keeps 768 MiB above the threshold, and ends when that is gone. Settings > Grow the cache while downloading sets `cache_burst_mib` (off: 0). |
| TV platform integration: Back, targetSdk 37, local network permission, open-with, voice search, Watch Next | §11 | partial | `android/tv` (Java, compiled only in the APK job; not run on a device in CI). Back goes through `OnBackInvokedDispatcher` on Android 13+ (`BackDispatch`, registered only while the app has something to close; `enableOnBackInvokedCallback`). targetSdk is 37, compiled against android-37.2. Android 17 (API 37) blocks local network traffic without `ACCESS_LOCAL_NETWORK` (Nearby devices): on API 37+ the library asks for it at launch, and once it is declined for good (the system would no longer show the prompt) it says how to allow it in Android's settings and does not ask again; without it the console, API, DLNA and LSD reach no other device, while playback on the TV and internet peers still work. `OpenActivity` (a no-display trampoline) takes `VIEW` of `magnet:`, `application/x-bittorrent` content and `application/octet-stream` content whose path ends in `.torrent` (not `http(s)` links to a `.torrent`, which the app would have to download itself), `SEARCH` from other apps (no searchable configuration or suggestions provider, so the TV's system and Assistant search never reach the app), and Watch Next cards, and forwards them to the library's task; an add is named (`dn=`, or the file's display name) and confirmed before anything downloads. `WatchNext` mirrors Continue watching (up to 10) into TvProvider's Watch Next row; a row the viewer removed stays removed while the file stays in Continue watching. Search speaks through `RecognizerIntent` (the Speak button, or `KEYCODE_SEARCH` when the TV hands it to the app). Detail lists a pack in episode order (`Episodes`: SxxEyy and 1x03 numbers, then natural order of the path) with `Play next` after the last watched file, and an Up next prompt follows a file played to the end (a player's report, or the engine's `resume_finished` mark after VLC); `Play all` hands Vimu (`asusfilelist`/`asusnamelist`/`startindex`) and MX Player (`video_list`) the whole list, signed by one torrent-wide playback credential, and maps the file they stopped on back from the returned URL; for players without a list API (VLC, Just Player, others) it skips that prompt and launches each next file in turn until one stops part-way. Posters: an 8 MiB in-memory LRU plus `PosterCache`, an 8 MiB on-disk LRU of JPEG thumbnails in the cache directory (measured on first write); a state change updates a Home card's chip in place instead of rebuilding the rows. The plain-Java logic (links, formatting, episode order, library search, Watch Next plan, poster cache, memory pressure, cache burst allowance, stream watch cadence) has JVM tests run by `android/tv/test.sh` with a JDK alone (CI job `tv-tests`). Not done: no API-field contract test between `SeedpipeApi` and the server's JSON; `LibraryActivity` (about 3,400 lines) still holds Home, Detail, buffering and the Phone panel, with only Settings split out; no system or Assistant search. |
| One-time pairing codes and the terminal QR code | §11 | implemented | `httpd/src/pairing.rs` (issue, redeem, throttle), `/ui/pair`, `bin/seedpipe/src/pair.rs`, `seedpipe pair`. With `--mdns` the LAN console also answers the advertised `HOST.local` name. The QR code needs the console on the LAN over plain HTTP: with HTTP on loopback and only HTTPS on the LAN no QR is printed and `seedpipe pair` refuses (an HTTPS pairing payload waits for the TV app's client). The TV app's Phone panel shows a code it issues over loopback (`embedded.rs` mounts the API and passes the `Pairing` to the console, only in builds with the console and while it is on), never the token. |
| Self-signed HTTPS certificate (`serve --tls-self-signed`) | §11 | implemented | `httpd/src/self_signed.rs` (a minimal X.509 encoder on ring, no new dependency), `bin/seedpipe/tests/self_signed.rs`. Its fingerprint is printed and carried in pairing codes. With `--web-ui` the console is on the HTTPS listener too: with a token it admits other devices there (any Host name, since the browser has checked the certificate against it) without `--lan-control`, its session cookie is `Secure` and named apart (`__Secure-seedpipe_ui`) so the two consoles keep their own sign-ins, form posts must come from the `https://` origin, and links for other players default to the plain-HTTP listener when it is on the network. Desktop `serve` only: the TV's embedded server has no HTTPS listener. Pairing QR codes still point at the plain-HTTP console. |
| mDNS advertisement (`serve --mdns`) | §11 | implemented | `bin/seedpipe/src/mdns.rs`, behind the `mdns` cargo feature (off by default), Unix only. Tested on packets only; not exercised on a live LAN in CI. No name-conflict probing, IPv4 only; answers only its own subnet and multicasts a record at most once a second. |
| DLNA media server (`serve --dlna`) | §11 | implemented | `httpd/src/dlna/` behind the `dlna` cargo feature: SSDP (`ssdp.rs`, UDP 1900 shared through `SO_REUSEADDR`/`SO_REUSEPORT` with socket2, already in the tree), hand-written device and service descriptions, SOAP and DIDL-Lite (`xml.rs`), ContentDirectory Browse (Continue watching, torrents newest first, media files in natural order), ConnectionManager stubs, Samsung `X_GetFeatureList`/`CaptionInfo.sec`. Read-only; answers only LAN and link-local peers (never loopback or the advertised address, which a local proxy or tunnel speaks from) and only a `Host` equal to the address SSDP advertises, which also builds the media URLs; Browse pages hold at most 200 objects, counted without copying file lists, on blocking threads two at a time; the SOAP scanner is linear and refuses bodies with more than 128 tags; SSDP retries with backoff without an address or port 1900, re-checks the LAN address every 30 s and moves (byebye, then alive) when it changes; media URLs `/dlna/media/{expires}.{hmac}/{ih}/{file}/{name}` are signed with a DLNA-only key (derived from the stored playback secret, so they survive restarts) and expire within two days. No eventing (SUBSCRIBE is accepted, nothing is sent), no transcoding, IPv4 only. One route and one handler dispatch the whole surface (each axum route is its own generic code): the feature adds about 146 KiB to the macOS arm64 release binary (149,152 bytes, +1.23%; 136 KiB and 91 KiB to the TV app's aarch64 and armv7 .so; measured 2026-12-03 after the review fixes), and is in the default build since 2026-12-13 (before, only in the TV app, to keep the release binaries small); nothing is served or announced without `--dlna`. Tested on packets, with a loopback engine and on a live LAN, and tried by hand on a Samsung Tizen TV and a Mi TV box. The TV app turns it on under Settings > Phone and service > DLNA for smart TVs (off by default; its .so is built with the feature), named after the TV's device name or model and announced on its Wi-Fi or Ethernet IPv4 address. |
| Update check (`serve` and the TV app) | §11 | implemented | `httpd/src/update.rs`: one `GET https://api.github.com/repos/lieranderl/seedpipe/releases/latest` 3 min after start, then every 24 h (after a failure 1 h, doubling up to 24 h), through the engine's egress with User-Agent `seedpipe/<version>`, following no redirects; drafts and prereleases are skipped, only `tag_name` is read (capped at 1 MiB, 20 s), and the release link is built locally. On by default; `EngineConfig::update_check`, `--no-update-check` or `no_update_check` (locked), else the saved `update_check`, which a save applies at once. Reported as `update` in `GET /api/v1/status`, a notice in the web console (library page, per version, and Settings > About), a line in `seedpipe status`, and a TV notification (`SeedpipeService`, once per version), which leads to the TV app's own downloader and installer. Nothing is downloaded by the daemon. |
| Strict clippy in CI | §5, §13 | implemented | `.github/workflows/ci.yml`: `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` on Linux, macOS and Windows. The workspace denies `unwrap_used`, `expect_used` and `await_holding_lock`. |
| Release pipeline, binary-size gate and release gate | §13 | partial | `.github/workflows/release.yml` (tag-triggered builds for every target, SHA-256 sums, a release-signed APK with a versionCode from the workspace version, gated signing, package manifests and an OCI image) has not yet run on GitHub. `size-gate.sh` (fails at more than 8% over the artefact's line in `.github/size-baseline`) runs in `ci.yml`, `android.yml` and `release.yml`; lines are recorded for the Android binaries and libraries, Linux musl x86_64, aarch64 and armv7, and both macOS slices. An artefact without a line passes with a warning, except where the gate runs with `--require` (`ci.yml`'s Linux x86_64 build and `release.yml`'s two macOS slices). `bin/seedpipe/tests/release_gate.rs` runs in every `cargo test`. See [Releasing](release.md). |
| `large_futures` lint | §5 | planned | Not enabled. |
| `cargo fmt --check` | §13 | implemented | `.github/workflows/ci.yml`, job `rustfmt`: `cargo fmt --all --check` with rustfmt's defaults (no `rustfmt.toml`) from the pinned toolchain. |
| Grep tests (no `spawn_blocking` or `block_in_place` in core, no unbounded channels) | §5 | implemented | `testkit/tests/source_rules.rs`, in CI: no `block_in_place` anywhere, no unbounded channel in production code, and `spawn_blocking` (core crates, modules and the binary) only at the blocking I/O its allowlist names (engine persistence and known peers, httpd settings, the CLI's stdin prompt), with a count per file. |
| Dependency rules and cargo-deny bans | §3 | implemented | `testkit/tests/source_rules.rs` checks the crate layering below from the manifests; `deny.toml` (licenses, bans, sources, advisories) runs in CI through cargo-deny, where a new advisory is reported without failing the push and fails the nightly run. |
| Test plan | §13 | partial | See the status table at the top of §13. |

## 2. Resolved disagreements

| Question | Options | Decision | Reason | Status |
|---|---|---|---|---|
| Who owns scheduling state | shared mutex vs. actor per torrent | **Actor per torrent** that owns a pure, synchronous `Scheduler` | No lock ranks and no lost-update `try_lock` hand-offs. The scheduler can be simulated deterministically. Its cost is about 1–3 µs per event, under 1% of a core at 50 MB/s. | implemented |
| How hashing runs | inline `try_lock` vs. pool after the last block | **Incremental, ordered per piece.** Prefix chunks of 256 KiB or more go to the hash pool, at most one job in flight per piece. A tail of 256 KiB or less is hashed inline by the actor. | There is no race and no hop on the seek path for small tails. Runtime workers never hash large pieces. | implemented |
| Unit of RAM reservation | whole piece vs. 64 KiB slab | **64 KiB slab**, reserved when the first request inside that slab is sent | A 16 MiB piece with a 32 MiB cap can still have many partial pieces in flight. The cap is exact. | implemented |
| Pieces too large for the cap | reject with 507 vs. auto-raise | **Auto-raise the cap** to max(cap, 4 × piece_len) and log a warning; `doctor` explains | Better on TV boxes, and the cap is still honest. | implemented (up to 256 MiB, then 422) |
| Arena | per torrent vs. global | **One process-wide `SlabPool`** with a global coldness index | One budget, no exhaustion of the armv7 address space, no cross-actor round-trip to allocate. | implemented |
| Wire codec | own codec vs. reuse | **Reuse the leaf codec** for every message except Piece. Our framing reads the Piece header and the payload straight into the slab. BEP 6 ids 13–17 come from our 60-line extension codec. | The decoder is already fuzzed and in use, and we still get one copy per block. | implemented |
| Panic policy | abort vs. unwind | **Unwind plus a per-actor supervisor**, at most 3 restarts per minute, after which the torrent goes to `Error`. Any restart fails CI. | One bad torrent must not kill a TV-box server, and bugs still cannot hide. | partial: the supervisor is implemented; no CI check fails on a restart |
| Persistence | in core vs. later | **`MetaStore` trait in core, no-op by default.** The first implementation is `persist-redb`, an optional feature on by default for `serve` (§11, decided 2026-11-29). | This follows the user's "later as modules". redb is pure Rust, keeps one crash-safe file and needs no C toolchain for the Android builds. | implemented |
| Peer target | 128 vs. 50 | **Configurable.** Default 80 on desktop and 40 on the `tv` profile, clamped by RLIMIT_NOFILE. The default is settled by A/B in M3. Slow peers are replaced while a stream needs throughput (§8), so the target holds the fastest peers found rather than the first to connect. | Neither number has been measured yet. | partial: configurable and clamped; the M3 A/B has not run |
| Probe-reader demotion | demote early readers vs. not | **No demotion.** Continuation is judged by position, and index prefetch covers player probes. | Demotion slowed real seeks from players that open a new connection per seek. | implemented (head, MKV Cues / MP4 `moov` and tail prefetch) |
| Targets | parity vs. aggressive | **Speed-first gates** (§12) | Speed is the stated first priority. | partial: the §12 targets are measured by hand, not gated in CI |

## 3. Workspace layout

```
seedpipe/
  crates/
    types/      InfoHash, PieceIdx, BlockKey, Gen, Geometry, ByteRange, Clock, SlabBudget, errors
    sched/      pure sync scheduler: piece/block state, EDF, critical push, dup, cancel, eviction choice
    store/      SlabPool, PartialPiece (atomic claims), VerifiedPiece (Bytes), PieceTable, WaiterMap
    wire/       framing, handshake, BEP 3/5/6/9/10/11, Transport trait (TCP, uTP), PeerConn
    discovery/  PeerSource trait; DHT, trackers, PEX feed, manual; PeerBook (backoff, last-good, bans)
    probe/      (planned) pure container probers (MP4, MKV/WebM, AVI, generic tail), MediaHints; fuzzed.
                Today the duration probers live in engine/src/probe.rs and container.rs (§1.1)
    engine/     Engine facade, torrent actor, peer tasks, hash pool, supervisor, NetMonitor, lifecycle,
                saved engine settings, known peers
    httpd/      axum/hyper: /stream, /api/v1, /metrics; rustls; Authenticator; module mount;
                settings API; web console (web_ui/, Lucide icons under ISC, LUCIDE-LICENSE.txt)
    testkit/    virtual clock, sim swarm (no tokio), loopback fake seeders, fault injection, verifiers
  bin/seedpipe/  clap CLI; embedded server for the TV app (JNI, in-place engine restart)
  android/tv/   Android TV app (Java): library, player hand-off, resume, settings; foreground service
  modules/      persist-redb; future disk-cache, transcode, acme: each a crate + feature
```

Dependency rules, checked in CI by `testkit/tests/source_rules.rs` (direct dependencies, from the manifests) and cargo-deny (`deny.toml`: licenses, banned crates such as OpenSSL, sources). `sched` also depends on `smallvec`, and `store` on `arc-swap`, `bytes`, `libc`, `windows-sys` and the SHA-1 wrapper:

- `types` depends on std, smallvec, bitvec and the leaf core crate (for cross-checks only).
- `sched` depends on `types` only. No tokio, no I/O.
- `store` depends on `types` only.
- `wire` and `discovery` never depend on `engine`.
- Modules depend only on the public APIs of `engine` and `httpd`.

**Third-party protocol leaf crates** (Apache-2.0, exact pinned versions): `librqbit-core` (magnet, metainfo, Id20, Lengths), `librqbit-bencode`, `librqbit-peer-protocol` (messages, handshakes, ut_metadata, ut_pex), `librqbit-dht`, `librqbit-tracker-comms` (we supply `TorrentStatsProvider`, so `left` is honest), `librqbit-utp`. `librqbit-lsd` (an optional feature) is planned and not a dependency.

The Cargo override enables checked bencode number and length parsing. A second override (`vendor/librqbit-dualstack-sockets`) makes interface binding compile on FreeBSD and the other BSDs, where it reports "not supported". The uTP transport handles transient UDP receive errors. DHT checks that the local worker responds and rebinds after it stops responding.

Piece SHA-1 comes from aws-lc-rs, through `librqbit-sha1-wrapper`'s `sha1-ring` feature (aws-lc despite its name). TLS (rustls and reqwest) and the HMAC signing of playback links and console sessions use ring, so a build links both. The planned criterion comparison of SHA-1 backends on ARM has not been run.

## 4. Key types and interfaces

```rust
// types
#[derive(Copy, Clone, Eq, PartialEq, Hash)] pub struct PieceIdx(pub u32);
#[derive(Copy, Clone, Eq, PartialEq, Hash)] pub struct BlockKey { pub piece: PieceIdx, pub block: u16 } // 16 KiB blocks
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd)] pub struct Gen(pub u32);
pub type Tick = u64; // monotonic µs
pub trait Clock: Send + Sync + 'static { fn now(&self) -> Tick; }
pub enum Admit { Normal, Critical }
pub trait SlabBudget { // implemented by SlabPool; faked in sim
    fn try_reserve(&mut self, slabs: u32, admit: Admit) -> Result<(), Full>;
    fn release(&mut self, slabs: u32);
    fn headroom(&self) -> u32;
}
pub struct Geometry { /* piece_len, total_len, file table */ }
impl Geometry {
    pub fn file_span(&self, f: FileIdx) -> ByteRange;
    pub fn pieces_for(&self, r: ByteRange) -> std::ops::Range<u32>;
    pub fn block_range(&self, k: BlockKey) -> ByteRange; // last block/piece short
}

// sched (pure)
pub struct Scheduler { /* pieces, peers, readers, inflight, dup bucket */ }
impl Scheduler {
    pub fn new(geom: Arc<Geometry>, cfg: SchedConfig) -> Self;
    pub fn on(&mut self, ev: Event, now: Tick, budget: &mut dyn SlabBudget, out: &mut Vec<Command>);
    pub fn next_wakeup(&self) -> Option<Tick>;
    #[cfg(any(test, feature = "sim"))] pub fn check_invariants(&self, budget: &dyn SlabBudget) -> Result<(), Violation>;
}
pub enum Event {
    PeerJoined { peer: PeerSlot, has: PieceSet, fast: bool, reqq: u16 },
    Have { peer: PeerSlot, piece: PieceIdx }, Choked(PeerSlot), Unchoked(PeerSlot),
    Rejected { peer: PeerSlot, key: BlockKey }, PeerLeft(PeerSlot),
    BlockDone { peer: PeerSlot, key: BlockKey, gen: Gen },
    HashProgress { piece: PieceIdx, gen: Gen, upto: u32, verdict: Option<bool> },
    ReaderOpen { id: ReaderId, file: FileIdx, pos: u64, end: Option<u64>, hints: MediaHints },
    ReaderMoved { id: ReaderId, pos: u64 }, ReaderWaiting { id: ReaderId, piece: PieceIdx },
    ReaderPaused(ReaderId), ReaderClosed(ReaderId), Evicted(PieceIdx), Tick,
}
pub enum Command {
    Request { peer: PeerSlot, key: BlockKey, gen: Gen, critical: bool },
    Retract { peer: PeerSlot, key: BlockKey },        // drop from unsent outbox, free
    Cancel  { peer: PeerSlot, key: BlockKey },
    Interest { peer: PeerSlot, on: bool },
    Hash { piece: PieceIdx, gen: Gen, from: u32, to: u32, inline_finish: bool },
    Publish { piece: PieceIdx, gen: Gen },             // build VerifiedPiece, wake, HAVE
    Reset { piece: PieceIdx, new_gen: Gen, strike: SmallVec<[PeerSlot; 4]> },
    MarkEvictable { piece: PieceIdx, on: bool }, Evict(PieceIdx),
    Escalate { reader: ReaderId, level: u8 }, Fail { reader: ReaderId, err: StreamError },
    Disconnect { peer: PeerSlot, why: DropReason }, Discover(Poke),
}

// store
pub struct SlabPool; // global
impl SlabPool {
    pub fn new(cap: u64, cfg: PoolConfig) -> Arc<Self>;
    pub fn alloc_reserved(&self) -> SlabRef;           // infallible: caller holds a reservation
    pub fn evict_coldest(&self, need: u32) -> u32;     // global LRU across torrents
}
pub struct PartialPiece { gen: Gen, slabs: Box<[OnceLock<SlabRef>]>, blocks: Box<[AtomicU8]>, /* Empty|Writing|Filled */
                          hash: Mutex<HashCursor>, contrib: Mutex<SmallVec<[PeerSlot; 8]>> }
impl PartialPiece { pub fn claim(self: &Arc<Self>, block: u16, gen: Gen) -> Option<BlockClaim>; }
impl BlockClaim { pub fn buf(&mut self) -> &mut [u8]; pub fn commit(self, from: PeerSlot) -> bool; } // Drop w/o commit => Empty
pub struct VerifiedPiece { slabs: SmallVec<[SlabRef; 4]>, len: u32, gen: Gen }
impl VerifiedPiece { pub fn slice(self: &Arc<Self>, off: u32, max: u32) -> Bytes; } // Bytes::from_owner

// wire / discovery
pub type BoxConn = Box<dyn AsyncReadWrite + Send + Unpin>;
pub trait Transport: Send + Sync + 'static {
    fn connect(&self, addr: SocketAddr) -> BoxFuture<'static, io::Result<BoxConn>>;
    fn wrap_inbound(&self, c: BoxConn) -> BoxFuture<'static, io::Result<BoxConn>>; // MSE seam
}
pub trait PeerSource: Send + Sync + 'static {
    fn start(&self, ih: InfoHash, ctx: SourceCtx) -> BoxStream<'static, SocketAddr>;
    fn poke(&self, ih: InfoHash, why: Poke); // fresh get_peers / re-announce, rate-limited inside
}

// engine (only public API for front-ends and modules)
impl Engine {
    pub async fn start(cfg: Config, mods: Modules) -> Result<Engine, EngineError>;
    pub async fn add(&self, src: AddSource) -> Result<TorrentHandle, EngineError>;
    pub fn get(&self, ih: &InfoHash) -> Option<TorrentHandle>;
    pub fn list(&self) -> Vec<TorrentSummary>;
    pub async fn remove(&self, ih: &InfoHash) -> Result<(), EngineError>;
    pub fn events(&self) -> broadcast::Receiver<EngineEvent>;
    pub async fn shutdown(self, grace: Duration);
}
impl TorrentHandle {
    pub async fn meta(&self, wait: Duration) -> Result<Arc<Meta>, EngineError>;
    pub fn open(&self, file: FileIdx, start: u64, opts: OpenOpts) -> Result<FileReader, EngineError>;
    pub fn stats(&self) -> TorrentStats; // atomics, no actor hop
}
impl Stream for FileReader { type Item = Result<Bytes, StreamError>; }
```

`EngineError` and `StreamError` are typed. Each carries its HTTP mapping: 404, 416, 503 with Retry-After, 504 on stall.

## 5. Runtime model

**Tasks**

- **Torrent actor (one tokio task per torrent).** It owns the `Scheduler`, the peer table, the reader table, the PeerBook and the lifecycle state. Its loop is `select! { biased; ctl, peer_events, hash_results, sleep_until(next_wakeup) }`. It has a single timer, so an idle actor makes no wakeups.
  - Inputs come over a bounded mpsc of 4096. When the actor falls behind, `send().await` slows socket reads, so backpressure flows into TCP.
- **Peer task (one per connection).** It owns the socket and runs read, write and timers in one `select!`.
  - Writes go through an `Outbox`: a leaf mutex holding priority lanes control > cancel > request > upload, with up to 64 messages coalesced per write. The actor can retract unsent requests from it. A peer that lets 2048 answers (control messages other than Have) or 2048 cancels pile up is closed: it makes us send more than it reads. Haves do not count, as only our own download makes them.
- **Hash pool:** min(2, cores − 1) std threads, at least 1, behind a bounded crossbeam queue of 2 × threads jobs.
- **Process-wide tasks:** one each for DHT, trackers, UPnP and NetMonitor, plus a socket supervisor.
- **Watchdog (planned, not built):** one std thread. Every 1 s it checks a runtime heartbeat (a 250 ms ticker) and each actor's `last_turn` atomic. A heartbeat more than 5 s stale produces a state dump and a metric. The watchdog never kills anything.
- **Runtime size:** `worker_threads = min(cores, 4)`, or 2 on the `tv` profile.

**Rules.** CI enforces the clippy rule and the grep tests (§1.1).

- No `block_in_place`, and no `spawn_blocking` outside an allowlist (grep test over crates, modules and the binary, `testkit/tests/source_rules.rs`). The engine and httpd call `spawn_blocking` for store reads and writes, the CLI for its stdin prompt; each such file is listed with its call count and reason.
- No unbounded channels in production code (same grep test).
- clippy denies `await_holding_lock`, `unwrap_used`, `expect_used` and `large_futures` in core crates. *Partial:* the first three are denied workspace-wide and CI runs clippy with `-D warnings` (tests may unwrap, `clippy.toml`); `large_futures` is not enabled.
- Every spawned task belongs to its parent's `JoinSet` and `CancellationToken`. *Partial:* a convention, not checked; some tasks are plain `tokio::spawn` that watch a `CancellationToken`.

**Locks.** This is the complete list, and none of them ever nest:

| Lock | Kind | Held for |
|---|---|---|
| `Engine.registry` | parking_lot RwLock | lookup, insert, remove; never across an await |
| `SlabPool.free` | Mutex | push or pop slab ids |
| `TorrentShared.lru` | Mutex | link or unlink evictable pieces |
| `Outbox` | Mutex per peer | push, retract, drain |
| `WaiterMap` | sharded Mutex | register or wake |
| `HashCursor` | Mutex per piece | uncontended: one job per piece |
| `TorrentShared.stolen` | Mutex | the pool pushes a stolen piece; the next turn takes the list |

The read hit path takes no locks. A block commit takes no locks (contributors are recorded in a fixed array of atomics). The first claim inside a 64 KiB slab pops one slab under `SlabPool.free`; mapping a new 4 MiB arena happens outside that lock.

## 6. Store and memory budget

**SlabPool**

- 64 KiB slabs, carved from 4 MiB anonymous mmap arenas that are created lazily. The pool is global for the process.
- `reserved + held ≤ cap` is checked by CAS on one `AtomicU64` that holds both the cap and the charged slabs, so the cap can move (cache burst, below) while torrents reserve: no reservation passes the cap in effect, and `SlabPool::lower_cap` never puts the cap below what is charged.
- Reservation happens in the scheduler at the moment it emits the first Request whose block falls in a slab the piece has not touched yet. The slab itself is allocated by the first `claim` that lands in it, under a provisional charge, so it is counted even if the piece is reset while the claim is in flight. Allocation fails only if the OS refuses to map a new arena.
- Releases are deferred to the end of the actor's turn, after its `Reset`/`Evict` commands have marked the piece's live slabs as orphans. A release followed by a reserve in the same turn reuses the slabs without touching the pool.
- **Emergency headroom:** `Admit::Critical` may go over the cap by at most one piece of slabs, used only for critical blocks. A seek therefore cannot deadlock against a full budget.
- **Hot free list:** up to max(4 pieces' worth, 8 MiB) of free slabs stay committed. A sweep every 1 s decommits slabs that have been free for more than 5 s, coalescing contiguous runs into one call each: `madvise(MADV_DONTNEED)` on Linux and Android, `madvise(MADV_FREE_REUSABLE)` on macOS, `VirtualFree(MEM_DECOMMIT)` on Windows (which commits the slab again before reuse). On a platform without decommit the sweep leaves free slabs committed and counts nothing. Arenas that stay fully free for 10 s are unmapped.
- At about 700 slabs/s (45 MB/s) the steady state has zero mm syscalls, and idle memory still goes back to the OS.

**Piece lifecycle.** Pieces are tracked in the scheduler. The shared side holds `ArcSwapOption<PartialPiece>` and `ArcSwapOption<VerifiedPiece>` per piece.

```
Absent{gen} → Partial{gen} → Hashing{gen} → Verified{gen} → (Evictable) → Absent{gen+1}
                     └─ hash fail / abandoned ────────────────────────────→ Absent{gen+1}
```

- **Generation counter:** every claim, `BlockDone`, hash job, hash result and Request carries `(piece, gen)`, and the actor drops any mismatch.
- **Reset and eviction never reuse memory in place.** They swap in a new `PartialPiece` (gen + 1). A `BlockClaim` holds an `Arc` to the old instance, so a late write lands in detached memory. The `commit` CAS fails because the generation changed, and the slabs go back to the pool when the last Arc drops. This closes the ABA race between claim, reset and reuse.
- **Claims are bounded.** `BlockClaim::drop` without a commit resets the block to Empty. A disconnect, read timeout or panic in the peer task therefore releases the block. A claim lives only for one `read_exact` under the 30 s per-message read deadline. That deadline starts with a frame's first byte. Waiting for the next frame has no deadline in `wire` and is cancel-safe, so the peer task applies its own idle and keep-alive policy.
- `Hashing` cannot be evicted.
- A `VerifiedPiece` reuses the partial piece's slabs, with no copy.

**Eviction** runs synchronously when `try_reserve` fails.

- Order of victims:
  1. never-read prefetched pieces outside every window, oldest first;
  2. LRU among Verified pieces outside protection;
  3. abandoned partials (no reader has wanted them for 5 s): Cancel their requests, gen + 1.
  4. last resort, only for a critical piece when nothing above is left and the emergency slabs are taken: a verified protected piece, LRU within the first rank that has one: (a) kept behind readers only (wholly behind pos, not pinned, not wanted); (b) outside every active reader's critical range (other readers' urgent, readahead or pinned pieces); (c) only for the piece an open reader is at, any other, a paused reader's window included; (d) likewise, a paused reader's current piece, last of all, so paused readers together cannot hold every slab while a player waits. A piece only paused readers want is fetched only into free memory while any reader is open (it evicts nothing and never takes the emergency space; one refusal skips the rest of the turn), so a window taken for a player is not fetched back at the player's expense until its reader resumes. Once no reader is open it evicts and ends lingering readers like any critical piece, so it is back before the torrent sleeps. The piece an open reader is at is never taken, so each such eviction moves a reader on. Only an open reader's critical piece takes a last-resort victim: a paused window that took one back would evict the player's pieces, and the two would churn for as long as it stays paused. Each reader's protection fits in the cap (below), but readers together can still protect all of it.
- Protected ranges:
  - for each reader, [pos − keep-behind, pos + window], keep-behind = min(2 MiB, 0.2 × cap);
  - pinned head and index ranges of files that have readers. The head is min(4 MiB, 2 pieces), the index ranges come from the prober, and the generic tail is max(1 MiB, 1 piece). The total pinned amount is capped at 15% of the cap, taken in this order: the head's first piece, the prober's ranges, the rest of the head, the tail. Each range skips pieces an earlier one pinned, so a piece counts once (an index at the end of the file often shares the tail's pieces). On the TV's 32 MiB with 2 MiB pieces (4.8 MiB of pins) that is the first head piece and one piece of the index, where the head alone took both pieces before.
  - The prober's ranges: while it waits for them, the 2 MiB it reads (the head, then for an MP4 with `moov` after `mdat` the 2 MiB there); for as long as the file has readers, the seek index it found in them, which ExoPlayer reads right after the head and ffmpeg and mpv at their first seek (the MKV Cues: from the position the first SeekHead gives to the end its own header gives if the head holds it, else to the next element the SeekHead lists, else the Segment's end; the MP4 `moov` box), at most 8 MiB.
  - One reader's position range spans at most cap − its pinned pieces − 1 piece, so one piece is always left to make progress with. Keep-behind gives way first, down to the current piece; then the critical, urgent and readahead ranges end there. At the default 64 MiB it can bind only with pieces of 8 MiB or more.
- **Cross-torrent eviction.** The owning actor marks a verified piece Evictable and links it into `TorrentShared.lru`. When a reservation does not fit, `try_reserve` calls `SlabPool::evict_coldest`. It takes the coldest evictable pieces across torrents, oldest `lru_head` first, and stops when the caller's own torrent holds the coldest piece; the caller's scheduler evicts its own pieces in its own order.
- **Turns.** The actor brackets each scheduler call and the execution of its commands with `begin_turn`/`end_turn` (one atomic word per torrent). The pool steals only from torrents that are between turns. A steal returns the piece's reservation to the pool at once, records the piece, and wakes the owner. The owner's next `begin_turn` returns the stolen pieces; the actor feeds them to its scheduler as `Evicted`, and the scheduler's release of each is absorbed by a credit instead of becoming reusable. So a steal can never race a release, or a reserve that reuses one, and no actor ever waits on another.
- **Pinned I/O.** HTTP and upload `Bytes` that still reference evicted slabs count as held until they drop. A frame is at most one 64 KiB slab and pins only that slab, not its whole piece. Each stream pins at most 2 frames.

**Budget rules**

- R1: payload is always ≤ cap + 1 piece. Only one critical piece can draw on the emergency space at a time so it can finish under memory pressure. That piece keeps the space until it is dropped or the budget has headroom again. Once it has all its slabs, another critical piece may take the ones left over, but only if they cover everything that piece still lacks: two pieces with a part each might both never finish. The first piece's own slabs stay taken while it is protected, so a critical piece that finds no victim and no emergency space takes a last-resort victim (victim 4 above).
- R2: the sum of readahead windows ≤ 0.8 × cap − pinned − critical reservations. It is recomputed whenever readers change.
- R2b: the sum of the readahead extents of download-bound readers ≤ max(0.8 × cap, min(0.95 × cap, cap − keep_behind − 1 piece)) − pinned − critical reservations. Windows, the urgent span and keep_behind stay under R2. Outside a download-bound reader's extent the cache holds mostly pieces it already read, evicted on demand, so the 20% margin buys nothing; more seconds of readahead let slow peers finish pieces before their deadlines (sim, 24 seeds of the hol scenarios: +4-5% read at 64 MiB, +2-3% at 32 MiB). The keep_behind term matters in small caches: at 32 MiB, 0.95 × cap plus 2 MiB behind the reader would not fit. `bulk_readahead_share` = `readahead_share` restores 0.7.0.
- R3: the effective cap is max(--cache, 4 × the largest registered piece_len), with a warning when raised. It is recomputed on every add and remove, so it drops back when a large-piece torrent goes. Raising stops at max(--cache, 256 MiB): a torrent needing more is refused with 422 `piece-too-large`.
- R4: memory outside the payload is bounded:

| Item | Budget |
|---|---|
| Peer state | ≤ 80 KiB per peer (64 KiB read ring, scratch, state); 80 peers ≈ 6.4 MiB |
| HTTP | about 16 KiB per connection, at most 256 connections per listener (32 from one non-loopback client), plus at most 16 being answered `503` |
| DHT | a few hundred KiB |
| Metadata | about 20 B per piece |

- Defaults: `--cache 64MiB` on desktop, 32 MiB on the `tv` profile.

**Cache burst (§6.4)**

A full cache is mostly pieces already read; what bounds a download-bound reader is how many seconds of its consumption the readahead covers (extent ÷ consumption rate, R2b), because slow peers finish a piece before its deadline only when that is a few seconds. So the cap may grow above `--cache` while a reader reads flat out, and comes back after.

- **Policy** (`seedpipe_sched::Burst`, shared by the engine and the simulator). Each torrent's scheduler reports `burst_demand`: the readahead seconds of its least-covered download-bound (`bulk`) reader, none while the engine's download limit holds it back. Every 500 ms the engine merges the torrents' demands and, while some reader is bound with less than 20 s covered, the cap grows by max(25%, 8 MiB), at most every 500 ms and only once the memory in use has reached the cap less 8 MiB, up to the limit. 20 s: in the sim (hol_desktop 64 → 256 MiB, 60 seeds, first 45 s) the gain kept growing up to it (+22% at 8 s, +25% at 12 s, +26% at 20 s); a slower reader covers more seconds and grows the cap less. 10 s after the last bound reader the target is the configured cap again (hysteresis).
- **Who counts as demand** (`burst_demand`'s two gates, `SchedConfig::without_burst_gate` turns both off). The burst pays only for a sustained, sequential reader that peers could feed faster. A reader in a seek storm does not count for 5 s after its seek (`burst_min_run`): a storm is a seek that ends a run shorter than 5 s that read under 16 MiB (`burst_min_run_bytes`; `Reader::run_from`, `seeked_at`). A file's first open counts at once, and so does a seek after a longer run: in the first version of these gates every seek held the reader back for 5 s, and a player seeking every 6-8 s or reading 32 MiB after each seek lost the burst (dup_mixed mean seek +14.5%, large_pieces_small_cap reader wait +12.9%, seek_desktop_open32 read rate -2.4%; now +1.4%, +0.4% and 0). No reader counts unless an unchoked, unsnubbed, sampled peer with room below its fill depth at a snapshot within the last second holds a piece no one has verified just past an open reader's readahead (`burst_need_room`, `burst_room_ahead`: `room_ahead` looks at most 256 pieces past each reader at the snapshot): idle capacity a longer readahead can put to work. A peer with room but nothing ahead (a leecher whose part the reader has passed) says nothing about more cache; counting it kept the gate open for good (uniform_slow_capped with one such peer: peak cap 241 MiB, now 99). With every peer at depth the swarm sets the rate and more cache only holds memory. A move forward over verified pieces only (a drain, `drain_is_playback`) and a player's reopen near the start after a container probe (`start_probe_bytes`) are playback, not seeks, for both gates. In the sim (seeds 1–15, platform burst, before the gates → now) the peak cap falls from 167 to 73 MiB on seek_storm, 241 to 107 on uniform_slow_capped, 88 to 67 on slow_swarm and 147 to 64 on fifo_ignore_cancel, with hol_connected, hol_desktop and hol_tv within 0.1% and slow_swarm's stall time 4.26 → 4.07 s. dup_mixed keeps its 224 MiB burst: its seeks every 6 s are no storm. `sim_burst_shrink` tests the grow and shrink mechanics with `burst_need_room` 0: its eight equal seeders keep every peer at depth.
- **Player-paced readers** (`burst_paced_secs` 20 s, `burst_paced_ratio` 1.5; 0 s off). A player reading at its playback rate is never bulk, and on the TV's 32 MiB a 2.5 MB/s player gets 18-20 MiB (about 8 s) of readahead where its window wants 20 s or more; TorrServer keeps up to 61 MiB ahead per reader. So each open, non-bulk reader (prebuffers aside; a paused one is not open) also reports `paced_need`: the cap at which its readahead would cover min(its window, 20 s) of playback, its share of what is left after pins and critical reservations, over the 0.8 share (R2), whatever the cap in effect (`burst_demand`'s `paced_cap`, the largest over the readers, merged as the largest over torrents). The cap grows toward it in the usual steps, never past it unless a bulk reader asks too, only while the room gate holds and the download rate is at least 1.5× what the open readers consume (`paced_grow`: the readahead is still filling, so the swarm can supply more), and only once the memory in use has reached the cap. It is held while the need is above the base, even while the swarm stalls: the gates only stop growth, and the memory held is the readahead the player is about to read. When only paced readers hold the burst it comes down to their need once the cap is more than a quarter above it; 10 s after no reader needs more than the base it is the configured cap again. The download rate alone cannot gate holding: once the readahead is full the download falls to the playback rate. In the sim (`sim_paced_tv_bursty`: TV profile, 2.5 MB/s player buffering 10 s, 8 seeders at 1.25 MB/s that all fall to 10 KB/s for 15–30 s with 25–45 s at full rate between, 240 s, TV allowance ramp, seeds 1–6) the player stalled 17 times for 109.9 s at a fixed 32 MiB, 6 times for 45.6 s with the burst as before (it grew only while the player refilled its buffer after a stall, and shrank 10 s after, dropping the readahead before the next stall), and twice for 1.2 s with paced demand (no seed above 0.7 s); the mean cap went from 58 to 68 MiB, the peak from 78 to 98 MiB (one seed; 78 MiB in four of six). That is the memory it costs: about 10 MiB more on average for this player, up to 20 s of its bitrate above what the base holds, within the platform allowance.
- **Prebuffers** (`BurstDemand::asked_cap`). A prebuffer holds what its caller asked: `seconds` at the media rate (1 MB/s until the probe knows it), sent by the engine as `Event::PrebufferTarget` (`Reader::prebuffer_target`). Its readahead takes up to that much of its share, and it asks outright for the cap at which its share holds all of it (the paced formula on its target, whatever `burst_paced_secs`), even while the download limit holds the torrent back. The burst goes to that cap at once, up to the limit, with none of the growth gates (the memory in use, the step pace, the room and supply gates): those keep a player's burst from holding memory it may not use, while a prebuffer names exactly what it wants and a player waits on it. It is held while asked, like a paced need. Before this, a prebuffer asked nothing and its target was the readahead of the configured cap: on a 4K remux at 8.7 MB/s a 64 MiB cache held 36.9 MB, about 4 s, for every Buffer before play setting from 5 to 60 s (measured on the RT-G2); now 5 s holds 43 MB and 10 s 86 MB, and 30 or 60 s stop at the 128 MiB burst limit (86 MB, about 10 s). A prebuffer is ready once it holds what was asked (within a piece), or all the cache can hold of it: `memory_limited` when the cap is at the burst's limit (or there is no burst) and the target is still short. The API reports `asked_bytes` and `memory_limited`, and the web console, the command line and the TV app say how many seconds the memory holds.
- **Auto buffer** (`BufferAsk::Auto`, `AutoBuffer`; the default of the API, the web console, the TV app, Lampa and `seedpipe stream`/`play`; `seedpipe playback` stays off unless asked). A fixed number of seconds is wrong at both ends: on a swarm well faster than the media 10 s is a wait for nothing, and on one slower than it 10 s runs out within the first minute. Auto asks for what the measured download leaves short: playing `h` seconds takes `h × media` bytes and brings `h × download`, so it holds `h × (1 − 0.9 × download / media)`, with `h` = 40 s, between 3 and 30 s (only 90% of the download counts: rates swing). The download rate is the actor's smoothed rate (`dl_smooth`, τ 5 s), the media rate the container probe's; the actor re-decides each second, right after that sweep's probe step (`sync_prebuffer_target`; the ask is one atomic, NaN bits for Auto, rounded up to whole seconds so the target moves only when it matters) and `PrebufferStatus` reports the choice (`seconds`, `auto`). While the probe is running an Auto session is not ready and shows the 10 s default's size; once the probe found no rate (a container it cannot read) Auto holds 10 s (`DEFAULT_PREBUFFER_SECS`; the probe-over flag is `ReaderState::media_probed`). The probe keeps its bytes pinned until it has read them, even when they were in memory at the start: an evicted head would leave an Auto session waiting forever. A probe that cannot finish at all (a head never scheduled: a piece larger than the pinned share of a small cache with no burst) counts as over 10 s after the session opened (`AUTO_PROBE_WAIT`), so Auto then holds 10 s. "Off" (0) still starts at once; the TV app's and Lampa's Prepare for playback and the web console's retry fall back to Auto instead of a fixed 10 s. In the sim (`sim_auto_buffer_tv`, TV profile, 180 s, seeds 1–8, against a fixed 10 s): a 2.5 MB/s player on `cold_start_tv` waits 5.25 s instead of 8.28 s, an 8.6 MB/s one 11.53 s instead of 14.25 s, `slow_swarm` 8.97 s instead of 11.03 s, none with an early stall (in the first minute of play); on `long_tail_tv`, slower than its media, it waits 22.97 s instead of 18.56 s and stalls early 27.9 times for 11.3 s instead of 33.3 times for 14.3 s. A 60 s horizon waited 3 s longer on the 4K start for nothing; counting the whole download stalled the slow swarm (1.1 early stalls a run); a fixed 20 s waited twice as long on the slow swarm. On the RT-G2 (the 4K remux at 8.7 MB/s, 64 MiB bursting to 128 MiB, cold, 8 alternating runs) an Auto session was ready in a median 11.1 s (mean 15.0) against 26.3 s (25.2) for a fixed 10 s: where the swarm kept up it chose 5 s (43 MB, ready in 8–11 s), where it fell behind 30 s, stopping at what the memory holds (86 MB, 22–26 s).
- **Limit.** min(`cache_burst`, configured cap + the platform's allowance), never below the configured cap. `cache_burst` is a total (`--cache-burst`, settings `cache_burst_mib`; 0 or not above `--cache` is off): 256 MiB on desktop, 128 MiB on `tv`. An explicit `--cache` stays the base, so the burst can only reach max(`--cache`, `cache_burst`). The allowance comes from the platform (`Engine::set_burst_allowance`) and is 0 until it is measured (`EngineConfig::burst_allowance`), so an embedder that never measures gets no burst: `seedpipe serve` and `seedpipe stream` set, at start and every 5 s, half of what would be available without the burst beyond 1 GiB (MemAvailable within the cgroup v2 limits of the process's own cgroup and its ancestors on Linux, so a container's `--memory` and a systemd unit's `MemoryMax=` both count, `GlobalMemoryStatusEx` on Windows, `kern.memorystatus_level` on macOS, plus what the burst holds now, so growing does not shrink it on the next reading), in 16 MiB steps, none under 2 GiB of RAM or where the memory cannot be read, so with all of it in use at least 1 GiB stays available; the TV app starts with none and grants up to 128 MiB from `ActivityManager` (§11 table, TV service lifecycle). A lower allowance shrinks at once.
- **One burst per process.** The controller drives the slab pool's cap, which every torrent's scheduler reads on its next turn (`Event::CapChanged`), so the burst is one budget shared by all torrents, not one per torrent; R3's 4-piece raise is the base it grows from.
- **Growing** sets the cap at once. **Shrinking** never puts the cap below what is charged, whoever lowers it (a controller tick, a lower allowance, or a torrent added, removed or unloaded while the burst shrinks: `Controller::set_base` applies the new base under the controller's lock): the controller first takes evictable pieces across torrents, coldest first (`SlabPool::evict_coldest`: no protected piece, so nothing a reader is about to read; already-read pieces became evictable first), then lowers the cap toward the target no further than what is still charged (`lower_cap`). Each scheduler's smaller cap shrinks its readahead, which unprotects more; the next tick takes those and lowers the cap again, until it reaches the target. I1 holds against the cap in effect at every moment.
- Telemetry: `/api/v1/status` `cache.burst`, torrent status `cache.cap_bytes`, `cache.burst` and `cache.bound_readahead_secs`, `/metrics` `seedpipe_cache_burst_limit_bytes` and `seedpipe_cache_burst_target_bytes`.
- Sim (`Scenario::burst`): hol_desktop 64 → 256 MiB reads +25% in the first 45 s (12 seeds, `sim_hol_desktop_burst`; +12% with the seek switches of §8, which lift the 64 MiB runs by 12% and the bursting ones by 2%; +7.2% with `slow_start_drain` (+13.8% just before it), which lifts them by another 10% and 3%), hol_tv 32 → 128 MiB +25% over 120 s (12 seeds; +7% in the first 45 s) with the whole allowance from the start; with the allowance ramping as the TV app grants it (none until its first poll, then 32 MiB more per 5 s poll) the gain is the same within 0.2 points (`sim_hol_tv_burst`, seeds 1–3: +15.9% and +15.7%). Whether the TV starts a burst at all depends on its 1 GiB start margin above the low-memory threshold while a player runs, not yet measured on a TV (the RT-G2 has about 1.5 GiB available idle), seek_storm, seq_download, uniform_slow_capped and large_pieces_small_cap within ±2%. `sim_burst_shrink` takes the allowance away and closes the bound reader: the cap is back at the base within a tick and, with the paced demand off, 10-11 s; with it, it comes down to what the 2 MB/s player beside it needs (60 MiB), never below what is held, and that player never stalls.

## 7. Download path

1. **Discovery runs in parallel.** DHT get_peers, all tracker tiers (an HTTP announce may take 10 s; each tracker has its own task, so a slow one delays nobody), PEX and LSD start together. A torrent that is not private also asks the built-in public trackers (`engine/src/public_trackers.rs`; `--no-public-trackers`, and off with the DHT). Trackers are asked at their own interval; a stream that stalls asks them again ahead of it (not for a private torrent), at first 60 s after the first announce, then after twice as long each time up to 10 min (`PeerSource::refresh`). LSD announces a torrent at most every 5 minutes while its discovery runs, and only with a reachable listener.
2. **Dialing.** Half-open limit of 32 (16 on tv). While a torrent has fewer peers than half of it, or than half the peers it wants (its peer cap) if that is more, dials older than 500 ms do not count, up to twice the limit in all: most addresses never answer, and near peers do so much sooner (`dial_room`). Half the limit alone was 8 peers on TV; past it every dead address held its slot for the whole probe, and on the RT-G2 41 of 51 dials in the first 5 s were such probes while about 300 addresses waited. TCP is tried first, and uTP starts if TCP has not connected after 300 ms. Connect timeouts are 4 s for TCP and 2 s for uTP (librqbit-utp sends its SYN once, so a live peer answers within a round trip). A first try at an address nobody has reached yet gives up after 1.5 s on both, then the address waits behind untried ones and is retried with the full timeouts. Those short limits only help while other addresses wait for the slot: when the book holds no more addresses that could be dialled, backing off or not, than the connector has room for (`dial_waiting`, `dial_patience`), every dial waits 4 s on both transports and sends a fresh uTP SYN every second, four in all (`Patience::Long`), and an address whose such dial timed out backs off at most 4 s (`SCARCE_BACKOFF`) instead of up to 60 s, for its first five failures in a row (`SCARCE_TRIES`); a dead address then backs off in full. A small swarm behind a lossy link or a slow host thus loses no peer to one lost SYN; a refused or blocked address backs off as before, and a big swarm keeps the short probe. The handshake timeout is 8 s. `Dialer::open_peer` runs the whole dial: connect, the MSE exchange with our BitTorrent handshake as its initial payload, then the plaintext redial the policy allows. A redial skips what lost last time (`Route`, one byte per book entry, `Dialer::open_peer_via`): with `prefer`, a peer that refused MSE (hung up on it or replied without it) and then took plaintext is dialled in plaintext at once (`require` still never dials plaintext); an exchange that timed out teaches nothing, as a slow or lossy link looks the same, and a peer that answered only over uTP (TCP failed; uTP merely winning the race, as when a TCP SYN is lost, does not count, or the peer would stay on userspace uTP for good) gets uTP first and TCP after the 300 ms head start instead. The plaintext redial inside a dial also starts with the transport that just answered. A dial that fails forgets the route, so a peer that changed is learned again; the metadata lookup dials without one. Magnet metadata lookups handshake in the dial stage too, so a silent peer does not hold one of the four metadata sessions.
   A magnet's metadata lookup dials much the same way (without `Patience::Long`): fresh addresses with short patience, then the failed ones with the `PeerBook` backoff. The peers still connected when the metadata is complete (at most 4 sessions and 16 handshaken peers waiting for one) go on as the torrent's first peers, unless it is private: what they said about their pieces and choking during the lookup is put back in front of their input (`PeerConnection::unread`). These connections run without BEP 6, and announce our pieces as Haves because it is too late for a bitfield. The peers that finished a handshake, then the latest 8 that the end of the lookup caught in the middle of one, go into the torrent's peer book as live, ahead of the known peers from the last session. The addresses that failed go in as failed, and the others the lookup heard of as untried (at most 1,024 each).
3. **Metadata.** ut_metadata pieces are requested from up to 4 peers, each asked for different pieces, with a hedged duplicate request after 800 ms. The result is verified as SHA1(info) = info-hash.
4. **Framing.** The peer task reads into a 64 KiB ring and decodes the length prefix and message id.
   - **Piece (id 7):** read the 8-byte header, then `claim(piece, block, gen)`. On success, copy whatever payload bytes are already in the ring into the slab, `read_exact` the rest from the socket straight into the slab, `commit`, and send `BlockDone`. If the claim is denied (duplicate, cancelled or stale), the payload goes into a 16 KiB scratch buffer and is counted as a duplicate.
   - Unsolicited or out-of-range blocks are dropped. More than 64 of them disconnects the peer.
   - **Every other message** is decoded by the leaf codec over a contiguous buffer. BEP 6 messages (HaveAll, HaveNone, Reject, AllowedFast, Suggest) are decoded by our extension codec.
5. **Hashing.** When the contiguous Filled prefix has grown at least 256 KiB past the hash cursor and that piece has no job in flight, the actor emits `Hash{from, to}`. When all blocks are Filled and the unhashed tail is 256 KiB or less, the actor finishes the hash inline. That should cost at most 0.8 ms at 300 MB/s; the criterion gate meant to hold it is planned (§13.8).
   - **Success:** Publish, set the have bit with Release, wake the waiters, queue HAVE.
   - **Failure.** Reset with gen + 1 and record the contributors. A peer is banned after 2 failures where it was the sole contributor.
   - **Bans** (`engine/src/banlist.rs`, per torrent, kept while asleep). The strike rule and smart-ban ban the same way. A ban by IP alone would also shut out honest peers on that IP: other clients on one host, peers behind one NAT, and loopback seeders in tests, where a corrupt seeder banned before the good one finished connecting left the torrent with nobody. So a peer we dialled is banned by its listen address (`ip:port`): dials to it, and the connector's known-peer list, leave it out, while other ports of that IP and inbound connections from it stay welcome. A malicious peer can come back from a new listen port, so once 3 listen addresses of one IP are banned the whole IP is, and every peer caught there costs a ban that needed bad data first. A peer that dialled us is known only by an ephemeral port, which says nothing about its next connection, so its ban covers its IP at once (dials and accepts). Peer ids are not used: a peer picks its own. `seedpipe_banned_ips` counts entries: whole IPs plus single listen addresses, so it drops by 2 when a third listen address folds into an IP ban. A peer banned by listen address can still dial us once from that IP; that inbound connection's next ban covers the IP.
   - **Parole** (`sched/src/parole.rs`). Without it a bad peer that is as fast as a good one can livelock a piece: the critical push hands blocks out by lowest eta, so every generation mixes good and bad blocks and fails, the sole-contributor rule never applies and smart-ban waits for a copy that never verifies. After 2 failures in a row of generations several peers sent blocks of (a sole sender's failure does not reset the count; verifying does), the piece is on parole: each generation is fetched from one peer at a time, so a failure can be pinned on a peer and a success gives smart-ban the verified copy. A single mixed failure does not start parole: it is usually one bad block among many honest ones, and fetching a 16 MiB piece from one peer can cost a waiting reader seconds. Blame on parole uses nothing a peer controls, such as which block lands last, when a late block arrives, or whether a refusal comes before or after another peer's block, and not who happened to start a generation either. Earlier designs blamed by such signals and were gamed: a corrupt owner answered its timed-out requests in a burst after the good peer's takeover block, refused one block forever once the good peer was barred, or let a slow good peer start each generation and then snatched it for speed. The rules:
     - **Owners named by the scheduler.** A request of a parole generation that has no owner makes its peer the owner (`PieceAux::owner`; every owner of the generation is kept in order in `PieceAux::owners`, with how its ownership ended). Nobody else gets a request or duplicate for the generation, the slow rule does not hold a peer back in favour of one parole keeps off the piece, and invariant I4 does not expect either. The engine takes no block it did not ask a peer for, so only owners' blocks enter the generation (checked in test and sim builds).
     - **An owner that stops hands the generation on, and is at fault.** It stops when one of its requests times out, it refuses a block (a BEP 6 Reject sent while it was not choking us; a peer that evicted the piece refuses it), it chokes us, it is snubbed, or it disconnects. It goes to the back of the turn order, its live requests of the generation are cancelled, and the next owner fetches the rest. The blocks already in are kept, so an honest owner that stalls near the end of a 16 MiB piece costs nothing but the hand-over. A block the old owner still sends was asked for and counts too. Requests the engine drops itself (the outbox at a choke, a block memory could not take) cost the owner nothing.
     - **A much faster holder takes the piece over, and answers for it alone.** When a holder would deliver the whole piece at least 4x sooner and a second earlier than the owner the rest (eta snapshots as in the slow rule; the owner is judged by the blocks it has yet to be asked for, since its queue is already in its snapshot), the generation restarts for it (its blocks are dropped as on an abandon, with no strike) and it is the next owner (`Piece::heir`), whatever its turn or when it connected. So a fast peer that choked us for a moment, or one that connected late, gets the piece from a slow owner, and whatever it then fetches is its own: a peer that takes over to spoil the piece is a sole sender and is struck. The owner it replaces is not at fault and keeps its turn. The generation stays the taker's alone: if the taker stops, it is at fault and the generation restarts again rather than passing on with its blocks (otherwise a bad peer could take over, stop on purpose and leave the next owner a mixed generation). A slot whose peers took the piece over and lost the generation twice (by stopping, being taken over, disconnecting, or sending a generation that failed) takes over no more for the piece (`Piece::outpaced`), whoever is in it: the engine gives a new connection the lowest free slot, so a peer that drops and reconnects lands in its own slot again, from any address. Reconnecting into a fresh slot buys no fresh takeovers either: the takeovers a peer lost while connected count against its origin once it disconnects, and so do a disconnect while it owns a generation it took over and a generation it took over that failed (recorded in the owner record when it became owner, so a taker that left before the verdict still counts). No peer takes the piece over once its origin lost two (`Scheduler::parole_lost`). The origin (`Event::PeerJoined::origin`, engine `banlist::parole_key`) is the listen address if we dialled the peer; for a peer that connected to us, its IP and the listen port it announced in its extended handshake before the join (BEP 10 `p`), else its IP alone, and two losses under an IP alone bar every origin of that IP. The origin is not the ban key on purpose: a ban needs bad data, so it may cover the whole IP of a peer we only know by its IP, but honest peers lose takeovers too (a rechoke, a dropped link), and keyed by IP alone one honest peer that left after two losses would bar its NAT neighbours. The announced port tells them apart, and other ports of an IP are not folded in, so honest neighbours that each announce their own port never bar each other. A port announced after the join is not used, so a peer cannot move to a fresh origin once it has lost. The price: two peers behind one IP that announce the same port share an origin, and a peer that announces a new port on each connection is held by its slot alone, two losses per slot as before this bound, so it must hold connections open to reach fresh slots, which the peer cap bounds. A taker that is choked or taken over and stays connected answers by its slot alone, so its rechokes bar no other peer behind its IP, and the losses an earlier peer left in a slot are not its successor's to carry to its origin. So nobody can keep restarting or spoiling the piece by reconnecting, into a fresh slot or its old one, and losses by other hosts bar no one. A peer that reuses a slot is no heir of a takeover.
     - **Blame by fault.** When a generation with one sender fails, that sender is struck (banned at its second sole failure) and goes to the back of the turn order. A generation gets several owners only when an owner stops, so when one with several owners fails, the owners that stopped are blamed and go to the back of the turn order. No peer is barred from taking over for a failure: an earlier design did that to the peer that took a generation over, and a malicious owner then got the only fast honest holder barred and kept the piece at a trickle (16 MiB in 409 s).
     - **Turns.** `Piece::passed` orders the peers that stopped or were blamed. The next owner is a holder with the earliest turn that is neither choked nor snubbed, and that can be asked a missing block: a holder whose own timed-out requests (open until they expire, invariant I7) cover every block still missing gives way, else it would hold the piece for up to a minute, so the generation after a failure goes to a peer that was not blamed for it: with one good holder, the bad peer spoils at most every other generation, and the good peer's own generation verifies unless the good peer itself stops. A peer that connected after the first turn ended (`Piece::turns_since`) comes after every peer that was there, so reconnecting buys no fresh turn (it may still take over by speed, and answers for that alone). Before a generation has an owner, its first block included, it waits for the holder with the earliest turn that would deliver the whole piece soonest (a peer gives way to one under 2/3 of its eta, an unsampled one to any sampled one), so a large piece is not left to a slow peer. Turns, the heir, `Piece::outpaced` and the piece's lost takeovers are cleared when the piece verifies.
     Parole never starts without hash failures, so an honest swarm is not affected.
   - **Smart-ban** (`engine/src/smartban.rs`). The actor remembers who committed each block of each partial piece. On a failure it keeps a keyed (SipHash, random key) digest of every block and its sender's address, for up to 32 failed pieces and up to 4 copies per block (a piece that keeps failing replaces its oldest copy whose digest another copy repeats, so differing copies outlast identical ones, else its oldest copy). A departed peer's address is kept for as long as a partial piece names it as a sender, so a sender is named whatever the churn. When the piece later verifies, every sender whose block differs from the verified bytes is dropped and its address banned, after a single failure and even when several peers contributed or the sender reconnected.
6. **Upload.** A Request for a piece we hold is answered with `VerifiedPiece::slice` `Bytes`, with no copy. If we no longer hold the piece, we send Reject to Fast peers. A non-Fast peer whose requests we have ignored 8 times is choked for 10 s. Per-client counts are kept in metrics.
7. **Choking.** Every 10 s, 4 regular upload slots go to the interested peers that sent us the most payload since the last rechoke (ties keep the peers already unchoked). While seeding nobody sends us payload, so every candidate ties and the regular slots stay with their holders (no ranking by our upload rate to them yet). 1 optimistic slot rotates every 30 s, round robin, over the other interested peers. Between rechokes a peer that loses interest or leaves frees its slot at once, and the best candidate takes it. Trackers get `left` = total − verified resident bytes, never 0.

## 8. Scheduler algorithms

**Readers and deadlines**

- Each reader has a `ReaderPlan{file, pos, rate_play, window, pinned}`.
- deadline(block) = now + (offset − pos) / max(rate_play, rate_advance, 1 MB/s). For a block that several readers want, the minimum is used.
- Classes, scheduled in strict order:

| Class | Content |
|---|---|
| Critical | The bytes needed for the next 1 MiB after pos, rounded out to whole pieces |
| Urgent | Deadline within 3 s, bounded by the reader's window with a minimum allowance from its cache share |
| Readahead | Up to the window |
| Index | Prober ranges and the generic tail. After the critical push the prober's ranges share each peer's room with the urgent class, half each (an odd slot goes to each in turn, `Peer::hint_turn`, 1 byte), then take what the urgent class leaves, before readahead: ExoPlayer reads them right after the head, ffmpeg and mpv only at their first seek, so neither waits behind the other |
| Warm-keep | Trickle requests to keep peers sampled (planned with keep-warm) |

- Nothing inside a reader's window is shuffled. Each want range has a frontier cursor, and selection scans forward with word-wise bit operations: the first zero of `have | requested`, masked by the peer's bitfield. A fill costs O(blocks emitted) and allocates nothing.
- **Piece affinity:** a peer prefers to finish a partial piece it is already working on.

**Window size**

- window = clamp(rate_play × T, max(2 pieces, 4 MiB), budget_share).
- rate_play is the EWMA (τ = 10 s) of position advance while the reader is socket-throttled. Before the first sample it is the prober's bitrate, or 8 Mbit/s.
- Playback and advance rate samples are capped at twice the estimated swarm supply, with a 1 MB/s floor on the cap.
- A new reader elsewhere in the file (a player's seek opens a new request) starts its advance rate at the file's last reader's, or the swarm supply, capped the same way, so its deadlines are tight from the start. The seed sets deadlines only: the urgent span grows with the advance this reader measures itself. Players refill at about 11 MB/s after a seek, and a 3 s urgent span at that seed queued 30 MB on peers that ignore cancels just before the next seek (FIFO simulation seek p90 210 → 252 ms).
- T depends on ρ = download_rate / rate_play: T = 20 s when ρ > 3, 40 s when 1.5 < ρ ≤ 3, 90 s when ρ ≤ 1.5.
- budget_share is proportional to rate_play under rule R2. A reader that reads flat out uses its measured read rate.
- **Readahead extent.** A download-bound reader fetches and protects further ahead than its window. Such a reader consumes about what arrives. It enters the state at ρ_consume = download_rate / consumption ≤ 1.5 and only while it waited in the last 3 s. It leaves above 3. Consumption is the advance-rate EWMA with unclamped samples, corrected for starting at zero. While download-bound, the extent and the reader's share are sized at consumption, capped at 2 × download_rate, and the extent's share is taken from R2b rather than R2. Otherwise the extent equals the window. A reader that reads flat out never yields a playback sample, so its window stays at the 8 Mbit/s default × 20 s ≈ 19 MiB. Under partial availability, peers holding nothing in that range sit idle. The urgent span and the cancel sweep's reach keep the window. The continuation test uses the extent, so draining what completed behind a gap is not a seek. A continuation re-open inherits the consumption state, and a seek restarts it.

**Pipeline depth (BDP)**

- depth_bytes = clamp(rate_ewma × (base_lat + 50 ms) × 1.5, 64 KiB, min(reqq, 250) × 16 KiB). reqq is what the peer's BEP 10 handshake advertises (250 until it sends one). A reqq that arrives after the peer joined drops the live requests above it (Retract, or Cancel once written), newest and non-critical first, and reopens them. The pipeline and duplicates never go past reqq. For the critical push reqq is a soft cap: the push may go past it by the requests estimated to be on the wire rather than in the peer's queue, rate × base_lat less the block being served (`Peer::queue_room`), so a near or unsampled peer never sees more than reqq, while a distant fast one can. If that estimate is high, a peer that enforces its queue drops or rejects the extra critical requests and they are reissued after a timeout or reject. A hard cap at reqq was measured to slow the randomized sim (regression seed 40 missed its 19 s target).
- rate_ewma uses τ = 2 s. base_lat is a minimum-filtered EWMA of send-to-arrival times for requests with no live request ahead.
- A new peer starts at 8 blocks and doubles per round trip (slow-start) while it drains its window: it delivered at least `slow_start_drain` (0.75) of the depth within one unqueued round trip (base_lat; the measured round trip grows with the queue). Each round trip is judged against the depth its requests went out under: what a doubling adds comes back a round trip later, so a peer is doubled once more before the window it cannot drain shows, and leaves holding up to four times the last depth it drained. A peer that held that share and did not deliver it in two round trips running is past its bandwidth-delay product and leaves slow start for the BDP depth (one such round trip can be an accident of where its blocks fell); a round trip in which we kept it under that share decides nothing, and the first step only starts the count, so a fast peer doubles one round trip later than before. The rate's growth (×1.25 per round trip) decides only at the depth's ceiling: below it the estimate, an average since the first request, passes that test by under 1% once a doubling's blocks come back a round trip late. On the desktop profile (`hol_desktop`, 12 seeds, 45 s) the rule reads 10% more at 64 MiB (9.54 → 10.47 GB) and 3% more bursting to 256 MiB. The rate rule alone let every peer double for most of its first second, because the estimate (τ = 2 s) still climbs whatever the peer gives: a 350 kB/s peer went from 8 to 64 blocks, three seconds of the pieces next to the player's head at 4 MiB pieces.
- depth is halved for a peer whose cancelled-but-arrived ratio is above 50%, because that peer ignores Cancel.

**Seek handling** runs synchronously in the actor, before the HTTP response headers are sent.

1. **Continuation test:** if an open or lingering reader of the same file has pos ≤ start ≤ pos + window, its plan is reused. Readers linger for 3 s after close with the plan frozen. Client IP is only a hint for inheriting rate_play. A lingering reader keeps protecting its window, but when an active reader's critical or urgent piece cannot get memory and nothing else is evictable, every lingering reader ends at once and frees its window.
2. **Retract and cancel.** Unsent requests that no reader wants are retracted from the outbox for free. On-wire requests no reader wants get a Cancel, except blocks of pieces that are more than 50% received and lie within 2 × window of some reader.
3. **Critical push.** For each critical block, pick the unchoked holder with the lowest eta = base_lat + (on_wire + 16 KiB) / rate, then add 16 KiB to that peer's virtual on_wire.
   - Order: the pieces readers wait for, the longest wait first, then the other blocks by deadline. A waiting reader can use nothing of its piece until all of it is in, so its last blocks are as late as its first. By deadline alone every reader that opened later went ahead of them, most of all for a parole piece (§7), which only one peer may send: a 16 MiB piece could wait for a whole 20 s run (sim seeds 15256 and 41434). The price: a peer that holds the pieces of both gives the other reader no critical block until all of the waited piece was asked for, also when that reader is playing and short of a few blocks due soon.
   - Peers with no rate sample get eta = 2 × median base_lat and at most 4 critical blocks each.
   - The push may exceed a peer's depth by up to 8 blocks.
   - A peer whose eta is more than 1.5 × that of the best holder only gets blocks with a deadline more than 10 s out.

**Duplication (block-level endgame)**

- A critical or urgent block not received by t_sent + eta + max(0.5 × eta, 150 ms) is also requested from the next-best holder, with at most 2 extra copies (3 for the first 4 blocks after a seek).
- When a critical piece has 8 or fewer missing blocks, request one backup per missing block from the best available alternative. Late-request timers can add further copies.
- The first copy wins through the claim CAS, and the other holders get a Cancel.
- A received block is never discarded, and ownership of a received block is never taken away. The one exception to "no stealing" is the head rescue below: an unsent head request on a slow peer may be retracted and reissued; on-wire requests are raced, not taken.
- A token bucket caps duplicate traffic at 5% of the trailing 10 s rate, with a 1 MiB burst. Its 1 MiB/s rate floor applies while a reader is stalled (ladder ≥ 1) or a head rescue is pending.

**Slow peers and the head** (`fill.rs` `slow_skip`, `dup.rs` `rescue_head`)

- **Deadline rule (0.7.0).** A peer skips a piece if it would miss the piece's deadline while another unchoked, unsnubbed holder would meet it, or, when nobody can, while another is at least 4× faster and 1 s sooner.
- **Bandwidth-relative rule.** A sampled peer is *rel-slow* when its rate snapshot × `slow_ratio` (2) is below `top_rate`, the second-best sampled, unchoked, unsnubbed peer's. A rel-slow peer starts a piece only if it finishes with `slow_slack` (2×) to spare; otherwise it gives way to a holder that is both `slow_ratio` × faster in bandwidth and `slow_ratio` × sooner. A uniformly slow swarm has no rel-slow peer, and equal-rate peers never skip each other. That arm only counts a holder that had room at the snapshot (fewer live requests than its fill depth) and is not window-limited (BDP depth at min(reqq, 250)): a busy or capped fast peer would only queue the piece while the slow peer idles. In a supply-limited swarm (the TV's `slow_swarm`: two 0.6 MB/s and ten 0.2 MB/s peers for a 2.5 MB/s stream) every peer's capacity is needed; without the room check its stall time rose about 8× on seeds 1–3.
- **Deadlines do not loosen in a stall.** The rule's deadline uses max(deadline rate, `plan_rate`), a peak-hold of the reader's download rate (halving every 10 s) while it is bulk, so a stall cannot let slow peers back near the head. EDF order and the player's deadlines are unchanged.
- **Critical push.** While some peer that is not rel-slow has room (`fast_room`), a rel-slow candidate's eta includes the rest of the piece at its rate, so a low-latency slow peer with an empty queue no longer ties with a fast one. With every faster peer busy the head is spread over all peers by block eta, as in 0.7.0.
- **Head rescue.** Every `eta_refresh` (100 ms) while an open (not paused) reader is bulk or waiting, in its first `head_rescue_pieces` (2) partial critical pieces that have rescue candidates, a block whose only open copy is on a rel-slow peer that would deliver it after its slow-rule deadline (a block before the reader's position in a piece it waits on, after a seek into the piece, is due at once) is moved to a holder at least `slow_ratio` × faster: retracted for free and reissued if still in our outbox (`rescue_retract`; the slab stays reserved), else raced with one copy from the duplicate bucket. Only if the faster holder would deliver sooner than the slow peer's estimated time left. Parole pieces are skipped. A rescue never counts as a timeout, a snub or a parole strike. With no reader to guard, the duplicate floor is off again.
- All inputs but the judged peer's own live requests are the 100 ms snapshots, and those only grow within a turn, so the fill and I4 agree. `slow_ratio` = ∞ and `head_rescue_pieces` = 0 give exactly the 0.7.0 behaviour (`legacy_switches_reproduce_0_7_0`).

**Seeks on slow swarms** (`reader.rs` `set_ranges`, `dup.rs` `rearm_urgent`, `fill.rs` `slow_skip`)

On the RT-G2 a seek on a swarm of about 40 peers at 0.2–0.5 MB/s took over a second. The RT-G2 seek bench (`tvreg/seek_tv2.py`, `curl -r a-b`) asks for 4 MiB closed ranges back to back; seedpipe ignored the range end and queued about 16 MiB of readahead per seek on the slow peers, ahead of the next seek's head. The TV players we know of (VLC, MX Player, Just Player, ExoPlayer-based apps) seek with open ranges (`bytes=N-`), for which the engine passes no end: for them only the open-range rows below apply. Each part has its own switch (`SchedConfig::without_seek_fixes` turns them all off; `scenarios::legacy` too):

- **Closed ranges** (`range_end`). `ReaderOpen::end` carries the exclusive end of a closed HTTP range that stops before EOF (the engine passes `open_range`'s end; open ranges pass `None`). The end is honoured only for a seek: a start that is not a continuation while the file has another open or lingering reader, or a continuation of a closed reader that starts more than a piece past that reader's end. Then the reader's ranges stop there: the critical, urgent and readahead ranges end at the range end, the whole range up to the urgent limit counts as urgent, and once the reader is at its end it wants nothing (not the piece that starts there). The end is ignored for the file's first request and for a closed range that carries a stream on (its predecessor was open-ended, or its closed range ends within a piece of the new start): a client that reads the file in back-to-back closed chunks (Safari/AVPlayer, some DLNA renderers) or probes with `bytes=0-1` inside a prebuffer's window keeps the stream's full readahead. Honouring every end made each such chunk start cold (`sim_chunked_closed_ranges`, 2 MiB chunks at 1.5 MB/s, seeds 1–6: 24 stalls and 4.6 s stalled against 3 and 0.1 s with the switches off; now 1 and 0.1 s).
- **Seek critical span** (`seek_critical_bytes`, 4 MiB). For `seek_rescue` (3 s) after a seek the critical range reaches at least 4 MiB past the seek point, so the critical push spreads the first bytes block by block over the best holders instead of the class fill handing whole pieces to single peers. A seek is a fresh open, a move that is not a continuation, or a player taking over a prebuffer (the playback start); the first open counts too. Prebuffers never get the window: re-aiming one is not a seek anyone waits on. A timer replans when the window ends (`compute_wake`), so the widened range never outlives it even for a reader that does not move.
- **Seek rescue** (`seek_rescue`, 3 s). For that window the head rescue guards the reader's whole critical and urgent span, whether or not the reader is bulk or waiting, with the same duplicate bucket and copy limits.
- **Re-armed lateness checks** (`urgent_rearm`). A readahead request has no late-duplicate timer. When its piece enters a reader's critical or urgent range while it is the block's only copy, it gets one, due when its peer should deliver it (its rate over the bytes queued ahead of it, plus the late margin) or at the block's deadline if that is sooner.
- **A share of a large piece in the slow rule** (`slow_share_bytes`, 1 MiB). The class fill judged a peer by the whole piece: at 256 KiB that is a second of a slow peer's work, at 4 MiB it is 10 s for a 0.4 MB/s peer and 40 s for a 100 kB/s one, so with large pieces most peers got no readahead of a fast stream at all (its whole window is due sooner), while the fast peers that "would meet the deadline" were already at depth. Yet no peer fetches a large piece alone: every holder fills the earliest open piece. The rule now charges a peer with at most `slow_share_bytes` of a piece, or the blocks one fill hands it (its depth at the snapshot) if that is more, and compares every other holder on the same work; each later fill judges the next blocks against the deadline again. Pieces up to 1 MiB are charged whole, as before, so nothing changes for them; charging only the depth made the small-piece scenarios worse (`sim_hol_connected`: 141 partial pieces at peak for a target of 80; `sim_seek_tv_open`: p90 +17%). `sim_long_tail_tv` (a 55 Mbit/s player, 4 MiB pieces, TV profile, a long-tailed swarm): 53–54.5 Mbit/s over 15 minutes on seeds 1–6 (55 over the last 300 s; stalled 13–35 s) where the whole-piece rule read 29–45 and stalled for 164–417 s. Off (`slow_share_bytes` 0, or the relative rule off): the whole piece.
- **Peers with no rate yet** (`unproven_ratio`, 8). A peer with no rate snapshot was never held back by the slow rule, so each newcomer took its slow-start depth from the earliest open piece: on a cold start, with peers connecting over several seconds, slow newcomers kept taking the piece after the player's head. Such a peer is now judged as a rel-slow peer giving `top_rate` / 8, with everything it holds counted ahead of the piece, so its requests past the probe come from pieces due late enough for a peer like that. Its probe, `unknown_peer_critical` (4) requests, is never held back: a peer the rule kept off every piece could not show a rate (a parole piece's fast newcomer waited 42 s behind the slow owner). One that is fast shows it within a round trip (four blocks) and is judged by its own rate from the next snapshot. While no peer has shown a rate (`top_rate` 0, the very start) there is no rule: every peer is equally unknown. `sim_cold_start_tv` (4 MiB pieces, 30 peers connecting over 8 s, 15 seeds): with this and `slow_start_drain` the first 24 MiB arrive in 7023 ms instead of 8073 ms, seeks in 2879 ms instead of 2987 ms, duplicates 4.2% instead of 4.9%. Tried there and dropped for no gain: the deadline of a piece's first byte for all its blocks, a head rescue that moves far-queued blocks with a Cancel instead of a paid copy (+1.8% duplicates), a larger duplicate burst and endgame at 32 or 64 missing blocks.
- **Own work in the slow rule** (`slow_eta_own`, 1.5). The slow rule's eta is a 100 ms snapshot, so one fill could hand a slower peer several pieces, each judged as if it were the only one. A peer whose snapshot rate × 1.5 is below `top_rate` is now judged by its snapshot eta plus the bytes given to it since the snapshot. Peers about as fast as the best keep the snapshot alone: among equals each would look worse than the others' stale snapshots (seek_storm p50 143 → 220 ms when applied to all).
- **Read-ahead gate after open-range seeks** (`seek_ra_gate`, TV 4 MiB; desktop off). A reader that starts somewhere new while the file has another reader (prebuffers aside: a player's seek, not the file's first open, a player taking over a prebuffer, a reopen within 16 MiB of a first open's start within 10 s of it, which is playback start after a container probe (`start_probe_bytes`, `start_probe_secs`), nor a prebuffer) with no range end (`ReaderOpen::end` `None`, `Reader::open_ended`), or a seek move of such a reader (not a drain: a move forward over verified pieces only, `drain_is_playback`), wants nothing past `seek_pos + gate + ramp` for `seek_ra_hold` (3 s) after the seek: `ramp` is 1.25 bytes per byte read since the seek until the reader has read the gate (`seek_ra_ramp`), 3 per byte after it (`seek_ra_ramp_after`). The gate caps the readahead and the urgent span (`seek_ra_gate_urgent`); the critical range keeps its `seek_critical_bytes`. A continuation keeps its predecessor's gate, so a chunked client (whose first chunk is a first open, its later chunks continuations, and its seeks closed ranges) is never gated, and neither is a closed range, whose end already stops it. A timer replans when the hold ends (`compute_wake`, `reader_timers`). `seek_ra_gate_secs` can size the gate from a 30 s peak-hold of the download rate (`dl_peak`, refreshed with the snapshots); desktop would use 0.25 s, the TV the fixed 4 MiB. `SchedStats::gated_seeks` counts the seeks the gate closed on (the engine's debug log prints it as `gated_seeks`). Desktop ships with the gate off: on `sim_seek_desktop_open` it gains 657/762 → 611/750 ms, but a player reading 32 MiB after each seek takes 11–17% longer to fill (chain 38.4 → 44.4 s over seeds 1–15) whatever the gate's size, ramp or hold, because the many slow peers start the pieces after the head late; on the TV swarm that cost is 1%. The gate stays open once the torrent has downloaded faster than `seek_ra_gate_max_rate` (TV 14 MB/s; `Scheduler::link_max`, the highest rate seen at a snapshot): there the link outruns the swarm and the gate only puts duplicates on the head (dup_mixed with the TV profile and no downlink limit: mean seek +4.5% gated; its swarm peaks near 18 MB/s, the seek bench's behind 12 MiB/s near 12). The ramp stays 1.25: 2.0 kept a player reading 32 MiB after each seek within 2% of its fill before the gate without the cache burst (1.25: +4.8% reader wait; with the burst it reads 1% faster than before the gate) but cost the TV seek 12% and doubled the waste of abandoned reads. `SchedConfig::without_seek_gate` turns it off.
- **Carried rate** (`seek_rate_carry`, off). A fresh reader's urgent span could start from the consumption rate the file's last reader measured instead of the 1 MiB/s floor. It stays off: on peers that ignore cancels the wider span queues work the next seek never reads (`sim_fifo_peers_ignore_cancel` seed 1 seek p90 191 → 254 ms, as with the advance-rate seed above), and it gained nothing measurable on the seek benches.

`sim_seek_tv` (TV profile, 40 peers: 32 at 0.1–0.35 MB/s, a third of them sending only part of what they hold, 6 at 0.4–1 MB/s, 2 at 1.2–2 MB/s; 12 MiB/s shared downlink; 64 MiB; sixteen 4 MiB closed ranges at random offsets, back to back), its open-range variant and `sim_seek_desktop` (80 peers, 40 MB/s) measure it. Mean over seeds 1–9, switches off → on:

| Scenario | Seek p50 | Seek p90 |
|---|---|---|
| `sim_seek_tv_open` (open ranges, as players send) | 1267 → 1108 ms (−13%) | 1447 → 1265 ms (−13%) |
| `sim_seek_desktop_open` (open ranges; sim_run only) | 717 → 635 ms (−11%) | 1071 → 750 ms (−30%) |
| `sim_seek_tv` (closed ranges, as the bench sends) | 1267 → 758 ms (−40%) | 1447 → 993 ms (−31%) |
| `sim_seek_desktop` (closed ranges) | 717 → 563 ms (−21%) | 1071 → 700 ms (−35%) |
| `sim_seek_storm` | 143 → 142 ms | 169 → 171 ms |

The open-range rows are what a player that seeks with `bytes=N-` gets; the closed rows apply to clients that send closed ranges, and much of their gain is readahead not fetched at all (TV closed downloads 109 MB per run instead of 299 MB; open 269 MB). On the RT-G2 (11 December, public Ubuntu swarm, [benchmark](vs-torrserver.md)) the open-range median went from 2.48 s (0.7.0) to 1.95 s (−21%), against TorrServer's 1.28 s, and the closed-range median from 2.44 s to 1.18 s. With an open range the build still downloads about 21 MiB during a 4 MiB seek, as 0.7.0 did, against 4.3 MiB with a closed range, so even though the box's open-range gain was larger than the sim's (−13%), open-range seeks stayed about 50% slower than TorrServer's: the read-ahead after an open-range seek competed with the head, which the read-ahead gate above now holds back (TV only). On the box (12 December, command-line build with `--profile tv`) the gate brought the open-range median from 1.68 s (the build before it, same runs) to 0.98 s, against TorrServer's 1.22 s (p = 0.094, even; TorrServer's p90 1.62 s against 1.74 s), and the download during a 4 MiB seek from 20.8 to 9.2 MiB; closed-range seeks (1.07 s) and sustained speed did not move. The box's −42% beat the sim's −30% (−31% with the Wi-Fi model). On a Mac, with the gate off, open-range seeks stayed at 0.19 s (TorrServer 0.12 s). The own-work slow rule and the seek rescue carry most of the gain on the open variants (without them TV open p50 is 1468 and 1234 ms); the range end carries the closed ones. Re-arming is within noise on these scenarios and stays on as a cheap guard. The non-seek scenarios do not move beyond seed noise (seeds 1–9, read: hol_connected +4%, hol_tv −1%, seq_download +1%, uniform_slow_capped and hol_desktop 0%). slow_swarm's stall time is chaotic and the switches do not change it: over 50 seeds 3322 ms on against 3238 ms off, with single seeds swinging either way (seeds 1–9 alone show 4517 → 3529 ms, seeds 10–20 2586 → 3839 ms). Two targets moved: `sim_hol_connected`'s peak partial pieces after 10 s rose from a mean of 61 to 71 over seeds 1–9 (seed 1: 50 → 75; its target is now < 80) while its head wait p90 fell from 98 to 68 ms, and `sim_hol_desktop_burst`'s gain fell from +25% to +12% (target then +10%; +5% since `slow_start_drain`, which lifted the fixed-cap runs again) because the fixed 64 MiB runs read 12% more.

The plain sim under-predicted that gap (TV open p50 1.47x closed, the box 1.65x). Its downlink drops a Cancel's request whenever it is still queued at the peer and holds 100 ms of data before the senders back off. `scenarios::wifi_downlink` models the RT-G2 on 2.4 GHz Wi-Fi: a 300 ms bottleneck queue (`NetConfig::link_queue`) and 500 ms of each peer's upload committed to its send buffer, where a Cancel cannot reach it (`NetConfig::send_buffer`). It gives the box's ratio (1.58x over seeds 1–15); the send buffer is what matters, the queue alone changes nothing on seek_tv. The read-ahead gate, seeds 1–15 with the platform burst, before the gate → now (p50 / p90 ms, MiB downloaded per run):

| Scenario | Before | Now |
|---|---|---|
| `sim_seek_tv_open` | 1120 / 1292, 262 MiB | 785 / 986, 156 MiB |
| `sim_seek_tv_open_wifi` (Wi-Fi model) | 1272 / 1495, 294 MiB | 882 / 1086, 168 MiB |
| `sim_seek_tv` (closed) | 764 / 1002 | 768 / 995 |
| `sim_seek_tv`, Wi-Fi model (closed) | 805 / 1110 | 807 / 1097 |
| seek_tv_open, 32 MiB read per seek (`scenarios::long_reads`): seek p50, chain of 16 | 1164 ms, 63.6 s | 872 ms, 64.3 s |
| `sim_chunked_tv` | 0.004 s stalled | the same |

With every new switch off (`without_seek_gate().without_burst_gate()`) the sim reports are byte-identical to the build before them. The RT-G2 measured the same direction, larger: open-range median 1.68 → 0.98 s, 20.8 → 9.2 MiB downloaded per 4 MiB seek ([benchmark](vs-torrserver.md)).

**Request timeout**

- Timeout = clamp(4 × RTT EWMA, 2 s, 15 s). On timeout the block is reassigned and the old request stays open, so a late arrival is still accepted.
- 3 timeouts with no data, or 15 s with no block while requests are outstanding, marks the peer snubbed: depth 1, no critical work.
- 60 s unchoked with no data disconnects the peer.

**Peer scoring and replacement** (`sched/src/score.rs`)

- A peer is *useless* once it has been connected for `replace_after` (60 s) and, all that time, choked us; or it is snubbed; or it holds no piece we lack. Useless peers score below every useful one. Within each group, a peer that holds the next piece a Paused reader lacks scores above one that does not, so a paused player keeps the peers that can serve its resume; then a lower shown rate scores lower. Which peer actually delivered the paused reader's critical piece is not tracked.
- **Slow under demand.** While a stream is throughput-bound (an open reader that is bulk, waiting, stalled or waited in the last 3 s), a peer is *slow* when it is past `turnover_probation`, unchoked, and its saturated rate (bytes per second over the time we kept it at depth, after at least `turnover_sat_min` of such time) is below min(`turnover_fast_enough`, max(`turnover_slow_frac` × the third-best peer's rate, min(`turnover_slow_floor`, half that rate))). The floor counts only for peers well below the best: when every peer is about as slow, our link or the download limit is the bottleneck and replacing peers cannot help; nobody is slow either while the download runs at 80% or more of the engine's download limit (`Scheduler::set_link_bound`). A peer never kept at depth that long has no saturated rate: the slow rule passes it over, so it holds a slot and delivers next to nothing. It is judged by the best rate it has shown instead (the planning rate, which does not age while the peer idles), once it is sampled; a peer that showed more and then ran out of work (a full cache) is therefore not slow, and an unsampled one is never judged. Nobody is slow for a reader that is comfortably ahead: `turnover_ahead_secs` (10 s) of its consumption, or half its readahead extent if that is less, verified in a row from its position. Such a player still reads as fast as the download allows, but better peers would only fill the cache sooner; a flat-out download is never ahead. Nobody is slow with fewer than `turnover_min_peers` sampled, unchoked peers, and at most `turnover_max_share` of the peers count. Exempt: parole owners, and the only unchoked, unsnubbed holder of a missing piece an active reader still needs (from its position to the end of its file, or in its index ranges), since a dropped peer is demoted for minutes and the reader would stall when it got there. Useless peers are not counted twice.
- `replaceable` = useless peers + min(slow peers, `turnover_dials`). While a reader plays and the torrent is at its peer target, the connector keeps up to `replace_dials` (4 desktop, 3 TV) dials in flight past the target, less those in flight and the overflow, and the inbound gate admits as many. A fresh connection then replaces the lowest-scoring useless peer (`DropReason::Replaced`) or, at most once per `turnover_every`, the slowest slow peer (`DropReason::Slow`); a seeder's rate counts `seed_bonus` (1.5) times. A slow peer with no request live goes at the faster `turnover_idle_every` (1 s): the fill gives it nothing, so its drop takes nothing from the stream, and in a long-tailed swarm most slots are held by such peers (`sim_long_tail_tv` with the whole-piece slow rule, where most connected peers get no work: without the idle pace the 55 Mbit/s player read 25–47 Mbit/s over the last 300 s on seeds 1–6 and never caught up; with it, 55 on four seeds. With `slow_share_bytes` few peers idle and all six reach it with or without the idle pace; the idle pace and the ahead test then halve the stall, 13–35 s against 24–86 s, with fewer slow drops on five seeds of six, 77–111 against 67–132). **Settling:** slow drops that bring no new fast peer (one that has shown `turnover_fast_enough`) stop paying. Once at least three peers are fast enough, each such drop doubles the gap to the next, up to 32 × `turnover_every` (and 32 × `turnover_idle_every`); with fewer, turnover first explores 60 such drops at full pace, so a swarm with no fast peer settles too. A change in the number of fast peers restores the full pace. A connection that completes inside the pacing gap is kept as overflow (at most cap + `replace_dials`); the actor's cap sync leaves that overflow while replacements are due and trims it as drops allow, never dropping a useful peer for it.
- **Dialling the better peers.** A slow-dropped peer is demoted in the peer book for 10 minutes and forgotten from known peers (not a ban). On every other close a seeder or fast peer is hinted in the book and moved to the front of known peers; a failed dial clears the hints. The PEX 0x02 flag is only a claim: it orders the peer ahead of other untried peers, lifts no demotion, and is gone after a failed dial, so a flood of unreachable "seeds" cannot crowd out peers that answered. The book dials fast hints first, then seed hints, then non-demoted, then by last success and failures, then claimed seeders. Among otherwise equal peers it goes by where the address came from (`Origin`): trackers, LSD, configured and known peers first; then PEX peers whose sender connected to them (the BEP 11 0x10 flag); then other PEX peers and the leftovers of the metadata lookup; then DHT values, the stalest. The classes are interleaved, not strict: the n-th peer of a class goes at slot n × 3, 4, 6 or 12 (weights 4, 3, 2, 1), so with all four plentiful one dial in ten goes to the DHT and a DHT-only peer is not starved. An address named again keeps the more promising of its origins: discovery passes a repeat on only from a more promising dial class than before (`dedup`, an origin byte per seen address), so a tracker naming what the DHT named first moves it up. Last comes a per-book salted hash instead of address order. The origin takes one byte of a book entry. The PEX 0x01 (prefers encryption) flag is not used: the default `prefer` policy already tries MSE first, and after the first connection the peer's own answer decides (its `Route`, under Dialing).

The fast-seeder and cache knobs (`SchedConfig`, `SchedConfig::tv()`; `EngineConfig::replace_dials`, `EngineConfig::cache_burst_bytes`; `BurstConfig`). Each part has an off-switch for rollback on a real swarm:

| Knob | Desktop | TV | Off |
|---|---|---|---|
| `slow_ratio`, `slow_slack` | 2.0, 2.0 | 2.0, 2.0 | `slow_ratio` = ∞ |
| `slow_share_bytes` | 1 MiB | 1 MiB | 0 |
| `head_rescue_pieces`, `rescue_retract` | 2, true | 2, true | 0; false = race only |
| `turnover_probation`, `turnover_sat_min` | 15 s, 3 s | 25 s, 3 s | |
| `turnover_slow_frac`, `turnover_slow_floor` | 0.25, 256 KiB/s | 0.25, 256 KiB/s | both 0 |
| `turnover_fast_enough` | 2 MiB/s | 1 MiB/s | |
| `turnover_min_peers`, `turnover_max_share` | 8, 0.25 | 8, 0.25 | |
| `turnover_every`, `turnover_dials` = `replace_dials` | 2 s, 4 | 5 s, 3 | |
| `turnover_idle_every` | 1 s | 1 s | ≥ `turnover_every` (also turns off the verdict on peers never kept at depth) |
| `turnover_ahead_secs` | 10 s | 10 s | 0 |
| `seed_bonus` | 1.5 | 1.5 | 1.0 |
| `bulk_readahead_share` (R2b, §6) | 0.95 | 0.95 | = `readahead_share` (0.8) |
| `cache_burst` (§6.4; `EngineConfig::cache_burst_bytes`) | 256 MiB | 128 MiB | `off` (0) |
| `BurstConfig`: `target_secs`, `step_frac`/`min_step`, `step_every`, `shrink_after` | 20 s, 25%/8 MiB, 500 ms, 10 s | same | |
| `burst_paced_secs`, `burst_paced_ratio` (§6.4, player-paced readers) | 20 s, 1.5 | same | `burst_paced_secs` = 0 |

`/api/v1/torrents/{ih}/status` reports `peers.known`, `peers.seeders`, `dial_results` (why peers were not reached) and `dial_sources` (the same dials by origin: `ok`, `timeout`, `refused`, `hung_up`, `other`; 40 counters per torrent), `peers.dropped_slow`, `requests.rescue_retracts` and `requests.rescue_dups`.
- When the wanted peer count shrinks (a paused player's warm phase, §10, or the end of a starving reader's dial burst), peers known to be useless go first, then connections that have not joined yet (newest first), then the lowest-scoring peers, the same way.

**Keep-warm** (partial)

- Implemented: a paused player keeps its torrent warm with its 8 best peers and its critical piece (§10). `keep_warm` is set with `serve --keep-warm` (`SEEDPIPE_KEEP_WARM`, config key `keep_warm`) and `stream --keep-warm`; 0 turns the warm phase off.
- Not kept: a critical piece still partly downloaded when the torrent sleeps is dropped with the other partial pieces, and the paused reader's readahead is not kept. Keeping a partial safely needs the scheduler's block bits reconciled with blocks the store committed after the peers were stopped (their BlockDone is discarded at sleep), else a refetch lands as a duplicate and the piece never completes.
- Planned: while the torrent is Active or Quiet, stay interested in the top K peers by 30 s rate (K = 40 desktop, 20 tv), each with one Warm-keep block request every 30 s.

## 9. Streaming path (HTTP)

**Request handling**

- `GET /stream/{ih}/{file}` looks up the handle (cached Arc), reads `Meta` (cached file table) and parses Range. It accepts `a-b`, `a-` and `-n`. Overlapping or adjacent multi-ranges are coalesced; otherwise the full body is sent with 200. Invalid ranges get 416. If-Range is checked against ETag `"<ih>-<file>-<len>"`.
- **HEAD** is answered from metadata only. It opens no reader, sends no request and does not wake the torrent.
- `open()` registers the reader with an atomic `pos`, sends `ReaderOpen`, and the 206 headers go out at once:
  - `Accept-Ranges`, `Content-Range`, `Content-Length`, `Content-Type` by extension, `ETag`;
  - `X-Stream-Id` for log correlation.

**Body `poll_next`**

- Load `slots[piece]` (ArcSwap). On a hit, yield `VerifiedPiece::slice` frames of up to 64 KiB (one slab each, so a frame never pins more than its slab), several per poll and chained across ready pieces, and advance `pos` with an atomic store. hyper writevs the frames; TLS makes one copy into rustls.
- `ReaderMoved` is sent only on a piece boundary, at most every 50 ms, or on a discontinuity.
- **Miss:** register the waker in the `WaiterMap` shard, re-check the slot (this avoids a lost wakeup and is loom-checked), set `waiting_since`, send `ReaderWaiting` once, and return Pending. A publish's wake removes the registration, so every miss registers again; a miss that finds its own earlier registration gone (the piece was published, then evicted before the poll) sends `ReaderWaiting` again, because the scheduler forgot the wait when the piece verified. `ReaderMoved` is throttled, so the scheduler takes a wait on a piece ahead of the position it knows as a move to that piece's start: the player has read everything before it. It does so even when the piece verified before the wait arrived, unless that piece is behind the position it knows: such a wait is stale (a backed-up inbox delivered it after a newer move) and is dropped, rather than seeking the reader back.

**Pause and close**

- No poll for 30 s marks the reader Paused. It keeps its critical piece, its readahead lapses, and it does not count as active. While every reader is Paused the torrent stays warm (§10).
- Dropping the body sends `ReaderClosed`. If the channel is full, a closed flag is set that the actor sweeps on its next turn.
- **Terminal error after the headers:** the body yields `Err`, so hyper resets the connection. A response never ends short and clean, because players would read that as EOF.

## 10. Lifecycle and failure handling

**Lifecycle**

```
Resolving → Active → Quiet → Asleep → Active
Removing (terminal, from any state)
```

| State | Entered when | Behaviour |
|---|---|---|
| Resolving | add | Fetching metadata |
| Active | A reader that is not Paused exists | Normal scheduling |
| Quiet | The last active reader closes or pauses | Keep connections and cached pieces for `sleep_after` (3 s by default). While every reader is Paused this is the warm phase: `keep_warm` (5 min by default, 0 = no warm phase), with only the 8 best-scoring peers kept connected and no dials beyond them |
| Asleep | `sleep_after` or `keep_warm` expires | Close peers, cancel dials and release cached payload, except the verified pieces Paused readers protect (their critical piece and the bytes just behind it, and pinned file ends). A paused reader's critical piece taken for a player (§6 victim 4) is fetched again once no reader is open; it is kept only if it is verified when the torrent sleeps. Partial pieces are dropped, a partial critical piece included. Keep metadata, paused reader positions and the peer book. A paused reader that closes while asleep releases its pieces |
| Removing | remove | Abort streams, close peers within 3 s, then remove the handle from the registry |

- Waking is a message to an actor that already exists, so a concurrent `get` cannot start a torrent twice.
- A newly added torrent starts discovery immediately so its first reader can use peers that are already connected.
- Asleep costs zero wakeups per second, and Quiet at most one per second.
- **Known peers** (with persistence only). A peer whose connection lasts 10 s is remembered for its torrent, up to 50, most recent first. The list is saved at most every 60 s without blocking the connector, and again when the torrent sleeps or stops. At the next start the connector loads it and dials those peers before trackers and the DHT answer, so a restarted engine (the TV app is often killed in the background, and a settings change restarts it) does not ramp up from zero peers. Each also keeps its `Route` (plaintext only, uTP), so the first dials after a restart skip what lost before; the routes are an additive tail after the entries (a `0` byte, then one byte per peer), written only when some peer has one, which builds that predate it stop reading at. A failed dial or a ban drops a peer from the list, and removing the torrent clears it.

**Metadata timeouts.** 15 s per peer. An attempt lasts 60 s, then retries with backoff from 5 s to 60 s. An HTTP request waits for them at most `wait_seconds` (0-120; default 20 s for an add; for `POST /api/v1/play` the metadata timeout plus 5 s, 65 s, so one play outlasts the engine's whole lookup and gets its `504`: the engine's timer starts a little after the request's, so an equal wait would usually end first with a `503`), then gets 503 with `Retry-After: 5`; it answers as soon as they arrive, and ending the request never ends the lookup. Resolution runs in a detached task per info hash, bounded by the 60 s metadata timeout, so it continues after the 503 and a retry joins it instead of starting over.

**Stream watchdog ladder.** The actor checks waiting readers on its timer.

| Waiting for | Action |
|---|---|
| > 1 s | Urgent duplication widened to all holders, depth boost for holders |
| > 3 s | `Discover(Poke)`: DHT get_peers now, ask the trackers again (not for a private torrent; at first 60 s after the first announce, then ever more rarely, §7), reset PeerBook backoff, send Interested to choked holders. The peer cap rises by max(target / 4, 4) for 30 s (at most one burst a minute); when the burst ends, the lowest-scoring peers above the target are dropped (`Replaced`) |
| > 10 s | Warning log and `stall` metric |
| > `stall_timeout` (30 s, configurable) without progress, or > `stall_hard_limit` (300 s, configurable, never below `stall_timeout`) | `Fail{StallTimeout{holders, peers, cause}}`, then connection reset |

Progress is a block accepted for the waited piece or for a piece in the reader's critical range: it restarts the `stall_timeout` clock (`Reader::progress`), so a large piece that still arrives below the stall rate (a 16 MiB piece under about 550 KiB/s with a 30 s timeout) is not failed; TorrServer never ends a stream itself. A connected holder alone is not progress. `stall_hard_limit` (`--stall-hard-limit`) still ends a wait on one piece that crawls. The 1, 3 and 10 s steps still count from the start of the wait. The cause is `no_holder` (no connected peer holds the piece), `no_progress` (one does, but sent nothing) or `hard_limit`, counted in `seedpipe_stream_stall_failures_total{cause}`. Cost: one tick per reader and a loop over the readers per accepted block.

**Network resilience**

- **NetMonitor:** every 5 s, `connect()` a UDP socket to one public v4 and one public v6 resolver address (no packet is sent) and compare `local_addr()`. This works without netlink. A link-local IPv6 source counts as no route: it reaches no public host, and macOS picks one now and then while a network without IPv6 comes up. It fires `NetChanged` on an address change, on loss of the route, or when at least 80% of a playback torrent's peers drop within 10 s from a starting count of five or more. Smaller peer losses use normal redial backoff. Every 30 s it also reads the interface addresses (loopback, link-local and multicast left out); when that set changes without moving the route (a second interface, a VPN, a renumbered prefix), peers stay connected, but every torrent announces afresh: its trackers' running announces end without `stopped` and new ones start, and DHT lookups restart, so the swarm learns the new address now instead of at the trackers' next interval. A route change does the same on top of `NetChanged`.
- The monitor signals actors and UPnP immediately. Actors reset backoff, re-announce and redial last-good peers. The monitor reboots the DHT after the observed routes stay stable for 500 ms. It checks routes more often during that wait and allows up to 2 s while at least one route is available. The next regular poll detects recovery when both routes are down. The DHT's own health checks can still recover a failed worker independently.
- **Data watchdog:** it only considers readers with unmet deadlines that have at least one unchoked holder, so a paused or backpressured player never triggers it.
- **Socket supervisor:** it owns the TCP listener and the uTP socket (*partial:* the DHT binds its own ephemeral UDP socket, and its own health checks rebind it).
  - Transient errors (EHOSTUNREACH, ENETUNREACH, UDP ECONNREFUSED, EINTR, EAGAIN) are logged and the loop continues.
  - Resource exhaustion on accept (EMFILE, ENFILE, ENOMEM, ENOBUFS) keeps the listener and backs off 500 ms.
  - Fatal errors cause a rebind with backoff from 100 ms doubling to 5 s.
  - Nothing in the network layer may exit the process.
- **Peer port.** The listener binds `[::]` and takes IPv6 and IPv4 peers on one port. TCP uses two sockets, `0.0.0.0` and an IPv6-only `[::]`: a dual-stack socket would bind beside another program's IPv4 listener on macOS and the BSDs (and lose IPv4 peers to it), and OpenBSD has none. uTP needs a single socket, so it binds dual-stack `[::]` after a probe bind of the IPv4 UDP port (without `SO_REUSEADDR`) shows no other holder, and IPv4 only where a dual-stack socket fails. Without IPv6, both are IPv4 only. The automatic port (0) is saved in the store under `bt_port_auto_v1` (decimal text) and tried first at the next start, so router forwards and peers' caches stay valid; if it is taken, a new free port is picked and saved, with no error. When a fixed port cannot be bound (another program holds TCP or UDP on it, or it is privileged), the engine logs a warning and binds a free port on the same address for this run. `bt_port_error` reports why the configured port failed while the running port is the free one; the web console and TV Settings say peers can still connect in but a router forward for the configured port does not reach it.
- **Outbound-only mode.** When no port binds at all (the listen address is not on this host), the engine runs without a listener instead of failing. Then:
  - no peer can connect in, over TCP or uTP, and there is no UPnP mapping;
  - outbound dials use TCP only, because uTP shares the listener's socket;
  - trackers are still announced to, with port 0, so they return peers and count the transfer;
  - the DHT, when enabled, still runs on its own socket and asks for peers, but announces no port (no `announce_peer`);
  - manual and known peers are dialed as usual.

  `GET /api/v1/settings` and `GET /api/v1/status` report the reason as `bt_port_error` with a running port of 0, `seedpipe_bt_listening` is 0, the web console's Settings show it in a notice above the engine fields (the port's running value reads `not listening`), and the TV app's Settings show it under the BitTorrent port row. With a fallback port as with no port, a restart on the same port would fail the same way, so that port does not count toward `restart_required`, nor as a pending change in the web console (no restart badge) or the TV app (whose **Save and restart** then does nothing).

**Supervision**

- An actor panic aborts its streams (players retry) and restarts the actor with fresh `TorrentShared`, a generation bump and an empty cache. After 3 restarts in one minute the torrent goes to `Error`.
- A panic in a peer task drops only that peer.
- SIGTERM: graceful shutdown in 3 s, hard exit at 5 s.

## 11. CLI, HTTP surface and module seams

**CLI.** Precedence is flags, then `SEEDPIPE_*` env, then config file, then saved engine settings (§11.1), then profile defaults.

```
seedpipe serve   [--listen 127.0.0.1:7373] [--https-listen 0.0.0.0:8443 --tls-cert F --tls-key F]
                [--cache 64MiB] [--peer-target 80] [--profile desktop|tv] [--bt-port 0] [--token T]
seedpipe stream  <magnet|file.torrent|infohash> [--file N|--largest] [--print-url] [--exec "<cmd> {url}"]
seedpipe info    <link> [--json]              # metadata + file list, then exit
seedpipe add|ls|rm|stop <...> [--server URL]  # thin clients of a running serve
seedpipe service install|uninstall|status     # systemd user unit, launchd agent
seedpipe bench   <link> [--scenario seq|offset|parallel|seek|all] [--rounds 3] [--baseline URL] [--json]   # planned; bench/ab.sh today
seedpipe doctor                               # port bind, state dir, fd limit and cache checks; the daemon's reachability, auth, version, persistence, BT port and disk
```

**HTTP**

| Route | Purpose |
|---|---|
| `GET/HEAD /stream/{ih}/{file}[/{name}]` | The stream |
| `GET/HEAD /stream/{ih}/{file}.vtt` | A sidecar subtitle (SRT or WebVTT) as WebVTT, authorised like the subtitle file's stream |
| `GET /stream?link=<magnet>&file=N` | Redirect to the canonical URL for a registered torrent; `temporary=true` first adds one that is not, under the rules of management (`auth::add_refusal`) |
| `GET /playlist/{ih}.m3u` | Playlist |
| `GET/POST /api/v1/torrents`, `GET/PATCH/DELETE /api/v1/torrents/{ih}`, `GET /api/v1/torrents/{ih}/files` | Control API (the list sorts and pages with a cursor of sort key and info hash). An add's or play's `link` may be an `http(s)` `.torrent` URL, fetched by the server (`httpd/src/fetch.rs`): only for admitted callers, at most two at once, 16 MiB, 20 s, 5 redirects, a redirect to a magnet used as the link, every hop to public addresses only unless `--fetch-private` (`engine/src/fetch_guard.rs`: a resolver that drops non-public addresses, so the connection uses only the checked ones, plus a check of address literals per hop), and no answer body ever echoed (fixed `torrent-fetch-failed` reasons) |
| `GET /api/v1/adds[/{ih}]`, `DELETE /api/v1/adds/{ih}` | Magnet adds in flight and recent failures; cancel or dismiss one |
| `POST /api/v1/play` | Register, pick the main file, prebuffer and return signed URLs in one call |
| `GET /api/v1/events` | Server-Sent Events from one sampler per router (about 1 s), a shared 256-event ring, at most 32 clients |
| `GET /api/v1/torrents/{ih}/files/{file}/info`, `GET /api/v1/openapi.yaml` | Container and duration from resident header bytes; the OpenAPI description (`httpd/src/routes.rs` holds the route table the contract test checks against the router and the spec) |
| `PUT/DELETE /api/v1/torrents/{ih}/files/{file}/resume` | Save (`{position_ms, duration_ms?}`) or forget where a player stopped (§11.1); 409 without persistence |
| `PUT/DELETE /api/v1/torrents/{ih}/files/{file}/watched` | Mark a file watched or unwatched (§11.1); 409 without persistence |
| `GET /api/v1/torrents/{ih}/debug` | The actor's scheduler stall report as plain text, for hosts without logs; unstable format. 409 when the torrent is stored or asleep, 503 when the actor is busy |
| `GET/PUT /api/v1/network-access` | TV app only, loopback only and never CORS: the extra HTTPS listener, its PEM pair (write-only, stored under `network_access_v1`) and exact web origins. Applied live: the pair is validated and a new port bound before the save, so a refused change (422) leaves the running listener. Certificate dates are checked on import, not at start, when a TV's clock may be wrong |
| `GET/PUT/PATCH /api/v1/settings`, `POST /api/v1/restart` | Saved engine settings (§11.1); PATCH changes only the fields it names. Restart returns 202 (the desktop daemon and the TV app restart the engine in place), or 501 `restart-unsupported` from a host without a restart hook |
| `POST /api/v1/pairing`, `POST /api/v1/pairing/redeem`, `POST /ui/pair` | One-time pairing codes: issue (management), redeem for the token (API) or for a console session (console). Present when a token is set |
| `POST /api/v1/access/ask`, `POST /api/v1/access/claim`; `GET /api/v1/access/requests`, `POST …/{id}/allow`, `DELETE …/{id}` | Access requests: an app asks for the token and collects it (open), and the holder of the token allows or refuses it (management). Present when a token is set |
| `POST /api/v1/shutdown` | Graceful stop, as SIGTERM (`seedpipe stop`). 202 from `serve`; 501 `shutdown-unsupported` on the TV, whose service owns the process |
| `GET /ui` and the routes under `/ui` | Web console (opt-in) |
| `GET /api/docs`, `/api/docs/{try.js,docs.css}` (feature `api-docs`) | API docs page with Try it; not an API operation, so not in the spec or the `routes.rs` table |
| `GET /seedpipe.js` (feature `lampa`) | The Lampa plugin (`integrations/lampa/seedpipe.js`, gzipped at build time): open like `/healthz` and readable from any origin (Lampa also keeps an offline copy by XHR), since it is public code with no secret; a client of the API, so not in the spec or the `routes.rs` table |
| `GET /metrics` | Prometheus text 0.0.4; the families are listed in [HTTP API](http-api.md#metrics). On the TV it also accepts a bearer token from the LAN |
| `GET /healthz` | Health check |
| `/dlna/...` (feature `dlna`, `serve --dlna`) | DLNA media server: device and service descriptions, ContentDirectory and ConnectionManager control, signed media URLs (below); not in the spec or the `routes.rs` table |

- Auth: the `Authenticator` trait supports optional header credentials for management. The playback endpoint issues expiring signed URLs scoped to a file or torrent playlist for players that cannot send headers.
- The debug report uses the same `debug_lines` the actor logs every 5 s at debug level: each stream's first missing piece and who holds its blocks, the readers' plans and partial pieces, and the busiest peers.
- API docs page (`/api/docs`, `httpd/src/api_docs`): it holds only the public API description, so it is served without a credential, but under the API's listener rules, so it never reaches further than the API it documents:
  - Listeners: the same listeners as the API (plain HTTP and HTTPS, the self-signed one included). A non-loopback peer on a `local_control` listener gets 403 `local-control-only`, as the API's management routes do; with LAN control or on the HTTPS listener other devices get it too. On the TV with LAN control off, the console reached from a phone links to a page that answers 403, as the API would.
  - Host: only IP literals, `localhost`, local-only names (one label, `.local`, `.lan`, `.home.arpa`, `.internal`, `.localhost`) and `--allow-host` names are answered, whether or not a token is set (the tokenless playback rule, `playback_host_allowed`). With a token the API itself answers any Host, since the token is the guard; the page has no token to check, so it refuses names a DNS-rebinding page could present. A rebound page could read only public text anyway, and its origin never holds the user's token. A reverse proxy's name needs `--allow-host`.
  - Policy: `default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`, `nosniff` and `Referrer-Policy: no-referrer` on the page, its assets and its refusals. No inline script or style; every spec string is HTML-escaped at build time and the script writes only `textContent`.
  - Token: typed by the user, kept in that tab's `sessionStorage` (or only the field when storage is off), cleared by Forget, never put in a URL or `localStorage`, and sent only as `Authorization: Bearer` on `fetch` calls to the page's own origin (`connect-src 'self'`) with `credentials: 'omit'`. The API accepts no new credential: cookies are never honoured for `/api/v1` (the console's cookie is scoped to `/ui`), and `/api/docs` is outside the CORS-covered paths, so `--cors-origin` changes nothing for it and CORS for the API is unchanged. Another site cannot drive the page (frames are refused) or read its storage.
  - Try it: a confirmation naming the method and path precedes every `POST`, `PUT`, `PATCH` and `DELETE`. A body is read up to 256 KiB; media, downloads and event streams show headers and size only and are cut off after 3 s. The page's own fetches are same-origin, so without a token they pass the cross-site guard like the console's.
  - `GET /api/v1/openapi.yaml` keeps its token; the page links it (and downloads it with the typed token) for import into Bruno, Postman, Insomnia or Hoppscotch.
- Web console on the LAN (the TV, `serve --lan-control`, or with a token on `serve`'s HTTPS listener): it is reachable over the LAN or a VPN only when the Host header is an IP literal (a DNS-rebinding attacker can only present a name), or, for `serve --mdns`, the one `HOST.local` name it advertises (not any `.local` name: where a unicast DNS server answers for `.local`, as on some Active Directory networks, another `.local` name could be rebound, so the allow-list holds exactly the machine's own), so over Tailscale use the device's 100.x address, not its MagicDNS name. The REST API on the TV stays loopback-only unless "Control from network" is on. With both the console and Control from network off, the TV binds `127.0.0.1` instead of `0.0.0.0`, so nothing on the network can connect.
- Lifecycle on the desktop: `serve` runs the engine and its routers in a loop. `POST /api/v1/restart` (and the console's "Save and restart") ends one run (the same 5 s limit as a shutdown) and starts the next with the saved settings, in the same process. The listening sockets are bound once: each run serves a duplicate of the socket (`try_clone`), so the address never changes, nothing else can take the port in between, and connections that arrive during the restart wait in the backlog. The store, the authenticator (playback signing key) and the console's playback hosts outlive the runs; the console's session key is re-derived from the store, or without a store comes from a key made once per process, so sign-ins survive either way. `POST /api/v1/shutdown` ends the loop like SIGTERM. A requested stop exits 0 even when the engine overruns the 5 s limit (it says so on stderr), so a service manager that restarts only failures leaves it stopped; a listener that fails exits non-zero. `seedpipe stop` waits for `/healthz` to stop answering, or to answer with an error status, which is what a reverse proxy in front says once the daemon is gone. Both hooks only flip a `watch` value (stop outranks restart), and the loop waits 200 ms before acting so the answer reaches the caller. Unlike the TV, a desktop restart has no fallback to defaults: a desktop engine start cannot fail on a saved setting (a port it cannot bind is reported as outbound-only mode, §10).
- Surfaces: the console is optional everywhere (`serve --web-ui`/`--no-web-ui`; the TV's "Web console" setting, on by default), so a host can serve the API, playback and `/metrics` alone. Plain-HTTP management from non-loopback clients is refused by the `local_control` layer (403 `local-control-only`) unless LAN control is on: `serve --lan-control` (flag, `SEEDPIPE_LAN_CONTROL` or config `lan_control`; `--no-lan-control` wins over all of them), which requires a token, or the TV's "Control from network" setting. The TV's "Web apps" setting (off by default) wraps the router in CORS for every origin (`CorsOrigins::any()`), for web apps such as Lampa whose origin is unknown or `null`: the TV always requires the token, so a page still needs it in a header, and an any-origin match never passes the cross-site guard (only a listed origin does); `serve --cors-origin '*'` is the same and refuses to start without a token. The TV passes these settings to `startNative` (`embedded::Surfaces`), and the restart hook keeps them across in-place restarts; changing one restarts the service. `Server::stop` waits for the store to close (up to about 5 s each for the engine, the runtime's blocking work and the last store handle; past that it logs a warning and returns), because on Android the store holds a file lock and the fresh `startNative` that follows must open it. That start retries for up to 5 s more while the store is still in use, and an in-use store never counts as a failure of the saved settings. With LAN control on, only header credentials count from the LAN (a `?token=` is refused). The CLI refuses to send a token over plain HTTP to a non-loopback server unless `--allow-http`.
- Pairing (`httpd/src/pairing.rs`, `bin/seedpipe/src/pair.rs`): a holder of the token issues a one-time code (`POST /api/v1/pairing`; `serve --web-ui` issues one at startup when its console is on the LAN and stderr is a terminal, and `seedpipe pair` asks for another). The code is 8 Crockford base32 symbols (40 bits, `XXXX-XXXX`; case, dashes and the look-alikes O, I and L are forgiven). A phone redeems it once, within 5 minutes, at `POST /ui/pair` for a console session (the same cookie a token sign-in sets) or at `POST /api/v1/pairing/redeem` for the token itself. The terminal shows it as a QR code of `http://<LAN address>:<port>/ui#code=<code>` (qrcodegen, behind the `web-ui` feature), whose sign-in script submits the fragment and drops it from history. It is printed only when the plain-HTTP console listens on the LAN with `--lan-control`; with HTTP on loopback (HTTPS only on the LAN) there is no console a phone can open, so `serve` prints no QR and `seedpipe pair` refuses rather than print a LAN address on the loopback port (pass `--console-url` to name another). A QR payload for an app that redeems over the pinned HTTPS listener comes with the TV app's pairing client. The `Pairing` lives in the `serve` process, outside the engine restart loop, holds one code, and is not persisted. On the TV each engine start makes its own `Pairing` (a restart drops the live code); the app asks for a code each time the Phone panel opens and shows the LAN console address with `#code=` as the QR code, and the token only when Control from network is on.
  - What a code grants: as much as the token, for at most 5 minutes and one use. Whoever reads it first (a photo of the terminal, a shoulder-surfer) is signed in instead of the user, who then sees the code rejected and knows it leaked. Revoke by changing the token, as for any sign-in.
  - Who can redeem: the console route has the console's reach (loopback, or the LAN with an IP-literal `Host` under `--lan-control`), and the API route answers only where other devices may manage the daemon (`local_control` refuses the rest with 403 `local-control-only`). The pairing routes exist only when a token is set.
  - Guessing: each client (an IPv4 address or IPv6 /64) gets one attempt per second (a `LoginThrottle` of its own, so pairing guesses do not use up token sign-in attempts), and 5 wrong codes from all clients together burn the code, so a guess succeeds with probability at most 5 / 2^40. The same 5 failures let anyone on the LAN burn a code (denial of service); the user issues another.
  - Exposure: the code rides in the URL fragment, which browsers never send, so it reaches no server, proxy or Referer log, and `serve` prints it only to a terminal, never into a service log. Over plain HTTP the redeem request, the session cookie and (for the API route) the token cross the LAN in cleartext, which is the exposure `--lan-control` already accepts; HTTPS removes it.
  - Console sessions: the cookie lasts 90 days and a request renews it about once a day, so a phone is paired once. It is an HMAC of the host and expiry under a stored key bound to the token, with no list of sessions on the server: signing out clears that browser's cookie only, and a copied cookie works at that address until it expires or the token changes.
  - Self-signed HTTPS (`httpd/src/self_signed.rs`): `serve --https-listen ADDR --tls-self-signed` makes an ECDSA P-256 key and a minimal X.509 v3 certificate itself (a small DER encoder on ring, which TLS already links, rather than rcgen): `CN=seedpipe`, subject alternative names `localhost`, 127.0.0.1, ::1, the listener's address and the LAN address, extended key usage server authentication only, 820 days of validity (Apple platforms refuse longer), backdated an hour for slow clocks. It is kept in the state directory (`self-signed-cert.pem`, and `self-signed-key.pem` with mode 0600), reused while its `notAfter` (read by a few lines of DER parsing) is more than 30 days away, it names every address it is asked to cover (each `iPAddress` name's DER is looked for in the certificate), and rustls accepts the certificate with the key, so a damaged, expiring, mismatched or moved-address pair is replaced (the WebPKI verifier checks the generated certificate in tests only: linking it into the binary cost about 17 KB more), and new at every start without state (`--no-state`). The state directory keeps it even when no store is open there (a build without `persist`, or a default store that failed to open); if the directory cannot hold it, `serve` says so and makes one for this run. A dual-stack `[::]` listener also names the IPv4 LAN address. Without a CA, clients pin its SHA-256 fingerprint: `serve` prints it, and every pairing code carries `https_port` and `tls_fingerprint` (`POST /api/v1/pairing`), which the QR fragment repeats as `&https=PORT&fp=HEX`. Pairing redeemed over that listener moves the token off cleartext HTTP for a client that pins (the TV app and other native clients). A browser cannot pin a fingerprint from a URL, so the QR code still opens the plain-HTTP console. A regenerated certificate (expiry, deleted files, a moved LAN address) changes the fingerprint, and pinned clients must pair again.
  - mDNS (`bin/seedpipe/src/mdns.rs`, the `mdns` feature, off by default, Unix only): `serve --mdns` runs a minimal responder (RFC 6762/6763) on port 5353, shared with mDNSResponder or Avahi through `SO_REUSEADDR`/`SO_REUSEPORT` (rustix, no new crate). It answers only for `_services._dns-sd._udp.local`, `_http._tcp.local` (a PTR to `seedpipe on HOST`), that instance's SRV (the HTTP port, `HOST.local`) and TXT (`path=/ui` when the console is on the LAN, else `/`), and `HOST.local` (A, the LAN IPv4 address), adding the records a browse needs next; one-shot queries from another port get a unicast answer with their ID and question and 10 s TTLs. It announces twice at start and sends a goodbye (TTL 0) at exit for its PTR, SRV and TXT records only. It does not probe for conflicts (the instance name carries the host name) and sends the host's A record without the cache-flush bit and leaves it out of the goodbye, so it cannot evict the system's own. It answers only queries whose source address is on the advertised address's subnet (read with `getifaddrs`; RFC 6762 §11), so a host off the link cannot use it as a reflector or make it multicast, and it multicasts each record at most once a second (§6), dropping repeats; one-shot queries from the subnet are answered by unicast without that limit. The console accepts the advertised `HOST.local` in `Host` (only that name, and only while the responder runs); tokenless playback already accepted `.local` names.
- Access requests (`httpd/src/access.rs`): the reverse of pairing, for an app on a TV where typing is the obstacle (the Lampa plugin). The app asks, without a credential, and gets a 32-byte secret to collect the answer with and a two-digit number to show; the console, the TV app or `seedpipe access` shows the same number with what the server knows of the app (its address, and the `Origin` a browser reports; the name is only a claim) and allows or refuses it. An allowed request yields the management token to the holder of the secret, and can be read again until it expires, so an answer lost on the way is not lost for good.
  - The number is no secret: it lets the viewer tell their app's request from one made by somebody else at that moment, so no two live requests share one.
  - Limits: in memory only, 5 minutes, 8 requests from other devices (and as many from this one, so the network cannot shut out a local app), 2 per client (IPv4 address or IPv6 /64), the same client and origin replacing its own; 30 s before a refused client may ask again; 1 KiB bodies that must be JSON, so another origin's page needs a preflight.
  - Reach: on the daemon, that of the API (`local_control`, `--cors-origin`). On the TV (`AccessRequests::opening`, `with_opening_surfaces`) asking is open to every device and origin from the start, and allowing turns on Web apps and, for an app that is not on loopback, Control from network: two atomics read per request, so nothing restarts and playback goes on. They outlive in-place restarts with the `AccessRequests`; `SeedpipeService.keepOpened` saves them to the preferences a fresh start reads. The routes are not on the TV's HTTPS listener, whose origins are listed by hand.
  - On the same TV the plugin opens `seedpipe://connect` after asking: the exported `ConnectActivity` takes nothing from the intent, reads the waiting local request from the engine and shows it over Lampa. Its buttons ignore input for the first second and touches through an overlay.
- DLNA (`httpd/src/dlna/`, cargo feature `dlna`, in the default build; off until `serve --dlna` or the TV app's "DLNA for smart TVs" switch turns it on): a read-only UPnP AV MediaServer on the plain-HTTP listener, which must listen on an IPv4 LAN address or on all addresses (`0.0.0.0` or `[::]`, in which case it advertises the IPv4 LAN address). SSDP answers on UDP 1900. One `/dlna/{*path}` route serves `device.xml`, `cds.xml` and `cms.xml`, SOAP control at `cds/control` and `cms/control`, SUBSCRIBE stubs at `cds/event` and `cms/event`, and media at `media/{expires}.{hmac}/{ih}/{file}/{name}`, which streams through the same range path as `/stream`. The tree is Continue watching (`c`), one folder per torrent (`t/{ih}`, newest first) and its media files in natural path order; an SRT subtitle named like a video is offered with it (a second `res`, `CaptionInfoEx`, `CaptionInfo.sec`). DLNA has no credentials, so every request is refused with 403 unless it comes from a LAN or link-local peer other than loopback and this host's advertised address, with a `Host` equal to that address; media URLs are signed with a DLNA-only key, name one file and expire within two days. Limits and size are in §1.1. It is merged after the CORS layer, so no web page reads its answers.
- Credential throttle: every non-loopback request with a header token (management, playback, the TV's `/metrics` exception) goes through the console sign-in's `LoginThrottle`. A wrong token blocks that client (IPv4 address or IPv6 /64) for 1 s; requests in that second get 429 with `Retry-After: 1`, and the token is not checked. Correct tokens reserve nothing. Loopback requests (the CLI, the TV app) are not throttled, except those a browser marks as cross-site (a web page from another origin open in a browser on this machine, which `--cors-origin '*'` lets through): those are throttled per page origin, so a hostile page cannot hold up another that has the token. Up to 64 failing clients are tracked; past that, new clients share one attempt per second whose failure is not recorded, so memory stays bounded. Up to 16 clients that gave the right token are remembered and keep their own limit, so a flood of failing addresses cannot lock them out (a newcomer can still lose the shared attempt to a constant flood). Requests without a credential get 401 and are not counted.
- Metrics: engine-wide counters live in `EngineMetrics` (atomics shared by every torrent), so `_total` series never drop when a torrent goes away. Hot paths do at most one `Relaxed` add, and the per-block and per-frame byte totals each sit on their own cache line. Values inside an actor (scheduler stats, unchoked peers, requests on the wire, resident pieces) are copied into atomics about once a second and when it sleeps or stops. A scrape only loads atomics and takes a few short locks: no actor messages. Labels take fixed value sets only. On the TV a LAN client may `GET /metrics` with the management token in an `Authorization: Bearer` header (only that route, method and header); guesses share the console sign-in's per-client throttle, which the `Authenticator` provides. Process and host gauges (`process_*`, `seedpipe_process_*`, `seedpipe_host_*`) come from a `HostSampler` closure that the binary registers on the router with `with_host_metrics` (daemon and TV alike), so `httpd` and the engine stay free of OS code. Every field is an `Option`, and a value the platform cannot read is omitted rather than written as 0: Linux and Android read `/proc/self/status`, `/proc/self/stat` and `/proc/meminfo` into one reused 4 KiB buffer and count `/proc/self/fd`; macOS counts `/dev/fd` and calls `getrlimit`, `proc_pidinfo(PROC_PIDTASKINFO)` (resident and virtual size, threads), `getrusage` (CPU time, peak RSS) and `sysctl hw.memsize` (no available-memory figure); Windows calls `GetProcessMemoryInfo` (working set and its peak), `GetProcessHandleCount` (reported as open fds), `GetProcessTimes` and `GlobalMemoryStatusEx` (no virtual size, threads or fd limit). Each scrape pays those reads inline in the handler (all are served from kernel memory and do not block); nothing is sampled between scrapes.
- Limits: header read 10 s, which also closes a keep-alive connection idle for 10 s between requests; a client that stops reading is aborted after 300 s. Each listener takes at most 256 connections, 32 of them from one client; a client is its IPv4 address or IPv6 /64, and loopback clients (local players, the CLI, the TV app) count only toward the 256. A connection over either limit is answered `503` with `Retry-After: 1` at once instead of waiting in the accept queue; up to 16 are answered at a time, and past that a refused connection is closed without an answer. Finished connection tasks, refused ones included, are reaped on every accept, so a flood of refusals holds no memory. `/metrics` reports open connections, the limits, refusals by reason and connections closed unanswered.

**Module seams.** Each is meant to be a trait in core with a default implementation, with implementations under `modules/` behind cargo features. Only `persist-redb` exists as a module; the web console and the DLNA server are features of `httpd`.

| Trait | Core default | Future module | Status |
|---|---|---|---|
| `Transport` | TCP, uTP | MSE/PE encryption, SOCKS5 | partial: the blocklist wraps the dial transports and every inbound connection passes through `wrap_inbound`; MSE (`mse` feature) runs between transport and handshake instead (§1.1); SOCKS5 and interface binding (`proxy` feature) are an egress transport and socket options rather than a wrapper (§1.1) |
| `PeerSource` | DHT, trackers, PEX, manual, LSD | custom | implemented (PEX is not a `PeerSource`: peer sessions hand it to the connector, §1.1) |
| `MetaStore` | no-op | persist-redb (torrents, resume positions, playback signing secret, engine settings, known peers) | implemented |
| `ColdSource { get(ih,piece) -> Option<Bytes>, offer(ih, Arc<VerifiedPiece>) }` | none | disk-cache tier, fed on eviction and read before network | planned |
| `MediaProbe` | MP4, MKV/WebM, AVI, generic tail | more containers | planned: probing is plain functions for MKV/WebM and MP4/MOV |
| `HttpModule { name(), routes(Engine) -> Router }` | none | transcode | planned (the web console and DLNA are `httpd` features) |
| `EventSink` (bus subscriber) | log | UI push, webhooks | planned |
| `Authenticator` | token | accounts | implemented (`NoAuth`, `TokenAuth`) |

### 11.1 Daemon persistence

`serve` uses the optional `persist-redb` crate by default. `--no-state` and a build with `--no-default-features` disable it. One-shot commands use `NoStore`. The engine's synchronous `MetaStore` runs on blocking threads. redb 5.0.0 is pure Rust and requires Rust 1.90 or newer.

| redb table | Key | Value |
|---|---|---|
| `meta` | Name | `schema` version; `playback_secret`, 32 bytes generated on first token-authenticated start; `engine_settings_v1`, the saved engine settings as JSON, `engine_settings_natpmp_v1`, its `natpmp` field (JSON `true`, `false` or `null`), and `engine_settings_update_check_v1`, `engine_settings_public_trackers_v1` and `engine_settings_cache_burst_v1`, its `update_check`, `public_trackers` and `cache_burst_mib` fields (the same); `peers/<infohash>`, a torrent's known peers and their routes (§10); `dht/nodes`, the DHT's node id and up to 256 routing-table nodes per address family |
| `info` | 20-byte info hash | Raw bencoded info dictionary |
| `torrents` | 20-byte info hash | Versioned record with name, add time, trackers, piece geometry, file list, resume positions and watched files |

**Schema.** A record's first byte is its encoding version (1–6; v4 adds player-reported resume times, v5 container durations, v6 the watched files). A record is written in the oldest version that holds it. Writing a record raises the `meta` schema to at least that version. This build reads schema 6 and refuses a newer one, so an older seedpipe refuses a file once it holds a newer record. Records of every older version load, and load as unwatched.

**Startup and recovery.** Startup reads only the torrent records. Listing, status, playlists and signed-link issuance work from those records without allocating actors or reading piece hashes. A loaded torrent idle for `idle_unload` (asleep, no stream open) is unloaded back to its record, so the cost stays with the titles in use rather than every title opened since start. First use loads the info dictionary and verifies SHA-1 against the info hash. If the dictionary is missing or invalid, the engine tries to recover it from peers and repairs the stored copy. If discovery fails, the record remains available for a later attempt. The daemon skips malformed records and refuses a newer schema or an incompatible redb version reported by redb. redb repairs interrupted transactions on open. Recognized corruption can be moved to a timestamped backup before a fresh database is created. An open-time sidecar lock serializes recovery, and redb holds its own lock while the database is in use.

**Durability.** The add and delete paths commit the record and info dictionary together with `Durability::Immediate`. Adds can succeed in memory with `persisted: false`. The daemon retries failed saves on its background write pass and at shutdown. A failed delete returns HTTP 503 and leaves the torrent registered for the caller to retry. HTTP 204 is returned after the durable delete. The engine serializes registration, deletion, lazy loading and background retries so a stale retry cannot overwrite a fresh mutation. Playback secrets are committed before the server starts issuing links.

**Resume and playback.** The writer samples active streams every two seconds. A stream qualifies after 10 seconds and 4 MiB served, which filters out short probes. Changed offsets are flushed about every 30 seconds and at shutdown. Clients receive optional file-relative `resume_offset` and Unix seconds `resume_at` from the files endpoint and can issue a range request from that offset.

Players that report where they stopped (MX Player, Just Player and Vimu, through the TV app) add a time: `PUT .../files/{file}/resume` with `position_ms` and an optional `duration_ms` (record v4). A reported time survives small moves of the byte offset (a player draining its connection) and is dropped once the stream moves more than 32 MiB. A stop in the last 2% or the last 60 s (at most the last tenth, so a clip or a song is not over when it has barely begun) counts as finished, clears the mark and marks the file watched. The files endpoint returns `resume_position_ms` (the reported time, else the byte offset scaled by a known duration) and `resume_duration_ms`. The web console shows "Stopped at X of Y", or "Watched to about N%" from the byte offset when no time is known (hidden under 1%), with Resume, Start over and Forget, and appends `#t=` to playback links. The TV app's primary button reads "Resume E02 · 30:04" and offers Resume, Play from the start and Forget.

VLC reports no position, because the app launches it in its own task with a plain `startActivity`. For those marks the engine reads the duration from the file's container header (`container.rs`: Matroska/WebM `Segment > Info > Duration` × `TimecodeScale`, MP4/MOV `moov > mvhd`) and scales the byte offset by it. The parser reads only bytes already in memory through a caller-supplied `read` and never fetches; the input is untrusted, so reads, siblings and the `Info` size (64 KiB) are bounded, arithmetic is checked and malformed structure means "absent". Probing runs on the files listing and on the resume list. The result is stored on the mark as `container_duration_ms` (record v5): `Some(0)` records "read, none there" so it is not read again, which means the first probe of any file raises the store to schema 5, and an older seedpipe then refuses it as newer. A player's `duration_ms` and `position_ms` always win. An estimated time is flagged `resume_estimated` and shown with `~`; clients start 10 s earlier (and the TV buffers from there), since the offset runs ahead of the picture by the player's buffer.

One rule decides what is worth resuming (`Resume::in_progress`): not finished (a reported time at 95% of the duration, else the offset at 97% of the file, since players buffer ahead and the tail holds credits or an MP4 index), and either a reported time past zero or at least 1% read. An estimated time alone does not pass the 1% floor, so a player that only read the headers is not offered. `GET /api/v1/resume` (Continue watching: newest first, `?limit` default 20, at most 100) lists the marks that pass on files not watched, and the files endpoint reports `resume_finished` and `resume_in_progress` so the console, the CLI (`seedpipe files`, `seedpipe resume`) and the TV (Home's Continue watching row, Detail's main button) apply the same rule.

**Watched.** A file is marked watched (`watched_at`, Unix seconds, in the record's watched list, v6) when its mark first becomes finished: a sampled offset or reported time at the end, a player reporting the end, or `PUT .../files/{file}/watched` (which also clears the mark). The mark alone used to say "watched", so any later stream backwards (a peek at an earlier scene, a rewatch) turned it back into a partial position. Now the watched state stays: a later stream moves the resume mark only, and a watched file stays out of Continue watching. Forget (`DELETE .../resume`) clears both; `DELETE .../watched` clears the watched state and a mark at the end, and keeps a mark part-way (a rewatch, which then returns to Continue watching). The files endpoint reports `watched` and `watched_at`; the CLI shows `watched` (`watched 12:34` beside a rewatch), the console and the TV a Watched mark, and the TV offers Mark as unwatched.

**Where a torrent starts.** With no file named and none stopped part-way, `seedpipe play`, the API's play and stream shortcuts, the web console's Play all (among the files the browser plays) and the TV's main button go on with the file after the last one watched, in file order. Else they start with the first numbered episode (`S01E01`), or the film (a video over twice the size of every other, unless it is one of a series, such as lectures and parts, or beside one), or the first file. A series is files of one folder with the same text before different numbers; one in folders below the film is its extras, unless those folders count up too (`Season 1`, `Season 2`). A numbered folder's only file counts as numbered when its name starts with a number. Passed over are season 0 beside other seasons, separate sound tracks (`.mka`, `.ac3`, `.dts`), other audio when the videos are over four times its size (unless some of it was played to the end and no video was), DVD menus, and videos named as a sample or an extra (`Sample`, `Trailer`, `Extras`, `NCOP`); after the number of a series such a word is a title ("Lecture 2 - Sample Spaces"), and an `S01E01` file with one is an extra only beside a larger file of the same episode. Extras go by name, not by size: a short lecture or a season in lower quality can be a fraction of another file, and leaving it out would also lose that it was watched. The rule is `crates/httpd/src/start_file.rs`, and again the TV's `StartFile.java`; both run the cases in `crates/httpd/testdata/start_file.txt`. The TV sorts numbered episodes first and the server sorts by path, so an oddly named pack can still differ. `POST /api/v1/play` and `GET /stream?link=` without a file, and so the Chrome extension, start by the same rule after the file stopped part-way most recently (`start_file` in `start_file.rs`, which the CLI calls too); without media they take the largest file.

Playback links remain usable until expiry across restarts with the same state directory and token. Using a different token changes the signing key.

**Engine settings.** Twelve fields can be saved so that hosts without a command line (the TV) can tune the engine: `cache_mib` (16–4096; 16–512 on 32-bit builds, and the TV host clamps it to a quarter of MemTotal at start), `cache_burst_mib` (0 for off; stored apart under `engine_settings_cache_burst_v1`, as `natpmp` is), `peers` per torrent (1–500), `bt_port` (0 picks a free port), `dht`, `public_trackers` (on by default, used only with the DHT on; stored apart under `engine_settings_public_trackers_v1`, as `natpmp` is), `upnp`, `natpmp` (stored apart, under `engine_settings_natpmp_v1`, so that builds from before it, which reject unknown fields, still read `engine_settings_v1` after a downgrade; absent, it is the profile default), `stall_timeout_secs` (11–600, above the 10 s watchdog warning), `download_limit_kib` and `upload_limit_kib` (0 for none, else 16–4194304 KiB/s; left out of the record while unset, for the same reason), and `update_check` (the daily [update check](guide.md#update-check), on by default; stored apart under `engine_settings_update_check_v1`, as `natpmp` is). Each is an override of the profile default, stored under `engine_settings_v1` and validated on save and on load. A save writes all five keys in one transaction and a load reads them in one snapshot. The web console, the API and the TV app all save through `SettingsService::update_blocking`, which holds one lock from reading the saved settings to applying the new ones, and runs to its end once started, so saves neither undo one another nor leave the engine behind the store. A field a launch option sets (flag, env or config file) is locked: it is dropped on save, before validation, and never applied. Launch options take wider ranges than saved settings (a cache under 16 MiB, a stall timeout over 600 s) but no peer target of 0. Settings apply at the next engine start, except the two rate limits and `update_check`, which a save applies to the running daemon at once. They are edited from the web console's Settings page ("Network & cache", with "Save" and, where the host can restart, "Save and restart"; the form carries the values it showed as hidden `orig_*` inputs and saves only the fields edited since, so it never reverts a save made after it was rendered), from `GET/PUT/PATCH /api/v1/settings` plus `POST /api/v1/restart` (PUT replaces the record; PATCH, like the console and the TV, changes only the fields it names, through `SettingsPatch`), and from the TV app's Settings screen, which restarts the engine in place (it sends only what was edited there, so it keeps the saved rate limits, which the TV sets through the web console its Phone button opens; its About > Check automatically saves `update_check` alone, with no restart). The view reports `saved`, `defaults`, `running`, `locked`, `persisted`, `restart_supported` and `restart_required`, plus `bt_port_error` (why the peer port could not be bound, §10) and `persistence_error`. Without persistence nothing can be saved (409).

**Location.** Use `--state-dir`, `SEEDPIPE_STATE_DIR` or JSON `state_dir`. Linux defaults to `$XDG_STATE_HOME/seedpipe` or `~/.local/state/seedpipe`, macOS to `~/Library/Application Support/seedpipe` and Windows to `%LOCALAPPDATA%/seedpipe`. Android requires an explicit state directory to enable persistence. The database is `seedpipe.redb`. On Unix the daemon creates state directories with mode 0700 and opens state files with mode 0600.

**Footprint.** The redb page cache is 1 MiB on `tv` and 4 MiB on desktop. On Apple Silicon macOS (rustc 1.100.1, release profile: fat LTO, symbols stripped), the binary measured 10.59 MiB without persistence (`--no-default-features --features web-ui`) and 11.37 MiB with it (the default build) on 2026-12-02, so persistence costs 0.77 MiB (0.76 MiB on rustc 1.91.0). The 10.79 and 11.70 MiB first measured here were unstripped builds of an earlier tree. The RSS table below is from that earlier run. The table shows medians across five launches of the TV profile. Each synthetic torrent had one 5 GiB file with 4 MiB pieces, giving a 25 KiB info dictionary. DHT and UPnP were disabled. Readiness includes process launch and an authenticated list request. RSS was sampled 400 ms after that request. [Benchmark script](../bench/persist_footprint.py).

| State | RSS | Ready | Database size |
|---|---:|---:|---:|
| Compiled without persistence | 9.64 MiB | 13.6 ms | — |
| Empty database | 10.52 MiB | 19.9 ms | 52 KiB |
| 100 lazy records | 10.77 MiB | 20.9 ms | 4.25 MiB |
| 1,000 lazy records | 12.39 MiB | 19.8 ms | 34.00 MiB |

Keep redb enabled by default. The 1,000-record run cleared the 20 MiB asleep target on macOS. The benchmark measured idle RSS and startup on macOS. Android runtime footprint and power-cut behavior require target-device tests.

**Coverage.** The daemon integration tests check clean restart, playback-link continuity, token changes, exclusive open, and acknowledged adds and deletes across SIGKILL. They also cover saved settings with the API docs page, and player resume times across a restart and their clearing. The engine and store tests cover lazy load, corrupt metadata repair, failed writes, resume offsets and times, schema handling and Unix file modes, and a peer that held a connection being redialled after a restart. The DHT's node id and routing-table nodes are saved every 5 minutes and at shutdown and seed its tables at the next start; piece data has no persistence implementation in this milestone. Peer discovery after a restart dials the known peers first, then uses the saved trackers and the configured DHT.

## 12. Targets

Reference setup: the same Mac and network, a 2.8 GB distro ISO with 2 MiB pieces, a 64 MiB cache, and medians of 3 interleaved A/B rounds against the frozen prototype. Prototype values are in parentheses.

**Seek** (time to the first MiB after a jump, warm swarm)
- p50 ≤ 0.30 s (0.53), p90 ≤ 0.80 s (1.68), max ≤ 2.0 s.
- Sim with 8 seeders at 5 MB/s and 50 ms RTT: p50 ≤ 0.20 s for seeks starting with two absent 2 MiB pieces, and p50 ≤ 0.15 s for other seeks. Overall p90 ≤ 0.25 s. Two absent pieces require at least 0.155 s to transfer before hashing.
- 16 MiB-piece torrent: p50 ≤ 0.8 s.

**TTFB**
- Cache hit: p99 ≤ 2 ms.
- Cold magnet: ≤ metadata time + 0.5 s.
- Wake from sleep with known peers: ≤ 0.8 s.

**Metadata**
- p50 ≤ 1.2 s (1.6), p90 ≤ 3 s.

**Throughput**
- Sequential 400 MB: gate ≥ 47 MB/s, stretch goal 50 (44.7).
- 300 MB from the 60% offset: ≥ 40 MB/s (37.1).
- 2 parallel streams: aggregate ≥ 40 MB/s (31.1), each within 15% of its fair share.
- Loopback fake swarm with 20 seeders: ≥ 150 MB/s on Apple silicon, ≥ 30 MB/s on an A53/A55 box.

**Waste**
- Duplicate bytes ≤ 3% of all bytes downloaded, and ≤ 5% in the seek storm.
- Cancelled-but-arrived bytes ≤ 2%.
- Zero received blocks discarded.

**CPU**
- Benchmark set ≤ 16 s (26.9).
- `fill` ≤ 5 µs p99 at 128 peers.
- Actor turn ≤ 200 µs p99.
- Body poll on a hit < 1 µs.

**RAM**
- Payload ≤ cap, plus at most 1 critical piece, at all times.
- Peak footprint ≤ cap + 32 MiB, i.e. ≤ 96 MiB (112).
- Asleep footprint ≤ 20 MiB (30), reached within 15 s of the last reader.
- tv profile (32 MiB cap, 40 peers): peak ≤ 64 MiB.

**Stability**
- 0 crashes and 0 wrong bytes over the 24 h soak.
- No stall over 10 s while an unchoked holder exists.
- M0 randomized simulation allows waits up to 19 s with a healthy holder in its 20 s scenarios.
- 40 concurrent streams with no download stop.
- After a network change: peers > 0 within 10 s, the previous rate within 15 s.

## 13. Test plan

Gate levels:
- **G:** every PR.
- **N:** nightly.
- **M:** manual or lab box.

The levels below are the plan. What runs today: CI (`.github/workflows/ci.yml`) runs strict clippy and `cargo test --locked --workspace --all-features` on every push to main, every pull request and every release tag, on Linux, macOS and Windows, so every test that `cargo test` runs without `--ignored` is G; CI also runs cargo-deny. The nightly workflow (`.github/workflows/nightly.yml`) is N: loom, Miri on the store's unsafe-path tests, 300 fresh simulation seeds in release mode, the ignored release gates with a perf history, 15 minutes of fuzzing per target, and the advisory scan.

| Section | Status | What exists |
|---|---|---|
| 13.1 Unit tests | partial | Most `types`, `sched`, `store` and `httpd` range tests exist under these or similar names and run in CI. The `wire` tests are named differently and BEP 6 has no round-trip test of its own; the `probe` golden tests are not built (the probers have their own unit tests in `engine/src/probe.rs`). |
| 13.2 Property tests | implemented | `prop_sched_store_model` runs in CI. |
| 13.2 loom and Miri | partial, N | Nightly: `store/tests/loom.rs` under `--cfg loom` (passes locally), and under Miri the store's pool unit tests, `miri_store_unsafe` and `regression_stolen_credit` (each passed locally, about 6 minutes in all). The rest of the store suite is too slow under Miri (whole-piece hashing and copies), and no other crate runs under Miri yet. Not yet seen on a hosted nightly run. |
| 13.2 cargo-fuzz | partial | Targets `frame`, `metadata`, `metainfo` (bencode, magnet and seedpipe's metainfo ingestion), `container` (both duration probers) and `range` (the `Range` parser). Seeds for `container` and `range` are committed under `fuzz/seeds/` and replayed by unit tests in CI. |
| 13.3 Deterministic simulation | partial | The scenarios in `testkit/tests/sim.rs` and 50 random seeds (`sim_seeds.rs`) run in CI, and 300 fresh seeds a night in release mode (a new block each run); not 1,000 per PR or 100k nightly. |
| 13.4 Fake-swarm integration | partial | `engine/tests` (swarm, supervisor, persistence, known peers, regressions) and `httpd/tests` (including TLS) run in CI. Some named tests are missing, such as `it_rss_after_sleep`; the throughput gate is `#[ignore]`d. |
| 13.5 Interop | manual | `wire/tests/interop.rs` is `#[ignore]`d and needs external seeders or a leecher. |
| 13.6 Real swarm | manual | `bench/ab.sh`, results under `bench/history/`; there is no `seedpipe bench`. |
| 13.7 Soak | planned | None. |
| 13.8 Micro-benchmarks | partial | No criterion benches. Nightly runs `fill_128p_4r` (`sched/src/tests/bench.rs`) and the loopback throughput and cache-hit TTFB gates in release mode, keeps their numbers as a history artifact, and fails when a scheduler median or the loopback cost is over 1.5x its line in `.github/perf-baseline` (`.github/scripts/perf-gate.py`); cache-hit TTFB, which has its own 2 ms p99 limit, and the tails are recorded only. |
| 13.9 Player matrix | manual, partial | Desktop players and the RT-G2 by hand; no recorded matrix. The TV install, upgrade, D-pad and hand-off checklist is in [Releasing](release.md). |
| Release gate | partial | `bin/seedpipe/tests/release_gate.rs`: reopening committed state (the only fixture is the current format) and previous-release state once one exists, auth, network recovery, an absolute idle-RSS ceiling with OS metrics (no growth gate). Runs in `cargo test`; against shipped archives only in the release workflow, which has not yet run on GitHub. |

Failing random seeds are saved as regression cases.

### 13.1 Unit tests (G)

**`types`**

| Test | Pass criteria |
|---|---|
| `geometry_spans_cover_exactly` (proptest: 1–200 files, zero-length files, short last piece) | Spans cover the range exactly with no overlap |
| `geometry_matches_leaf_lengths` | Same offsets as the leaf crate's Lengths |

**`sched`** (virtual Clock)

| Test | Pass criteria |
|---|---|
| `edf_orders_blocks_by_deadline` | Strict deadline order |
| `two_readers_share_by_rate` | Shares within 15% of the rate ratio |
| `critical_push_spreads_by_eta` | Critical piece spread over ≥ 3 peers when 4 or more are available; assignment within 1.3× of the ideal |
| `unknown_peer_capped_4_critical` | At most 4 critical blocks to an unsampled peer |
| `bdp_depth_formula`, `slow_start_doubles_per_rtt` | Match the formulas in §8 |
| `seek_retracts_unsent`, `seek_cancels_onwire`, `seek_keeps_half_done_pieces` | Behaviour as specified in §8 |
| `dup_after_timeout`, `dup_bucket_caps_5pct`, `endgame_at_8_missing` | Behaviour as specified in §8 |
| `window_by_rho` | T follows the ρ table |
| `admission_reserves_per_slab` | One reservation per new 64 KiB slab |
| `critical_uses_emergency_headroom_only` | Only Critical exceeds the cap |
| `evict_order_and_protection` | Victim order and protected ranges as in §6 |
| `backward_seek_in_a_small_cache_keeps_reading`, `a_reader_moves_on_while_another_fills_the_cap`, `random_ranges_never_stall_in_small_caches`, `concurrent_readers_with_lagging_moves_never_stall`, `an_idle_reader_and_pins_never_stall_two_readers` | No reader waits 10 s at caps below keep-behind + critical span, down to 4 pieces: one reader, several at once with throttled moves, and beside an idle or paused reader with pinned heads |
| `a_late_wait_on_a_verified_piece_still_moves_the_reader`, `slow_players_with_late_waits_never_stall` | As the engine behaves (slow polls, one `ReaderWaiting` per piece, delivered late, throttled moves): a wait handled after its piece verified still moves the reader, and no reader waits 10 s |
| `a_paused_window_and_a_player_do_not_churn` | A paused reader's window, at caps down to 4 pieces, is not refetched over and over while another reader plays |
| `paused_windows_beside_players_do_not_churn` | One to three players beside one to three paused readers in a 4-piece cache: no paused reader's piece is downloaded more than twice |
| `paused_heads_return_when_the_players_close` | Paused readers' current pieces taken for players are verified again within 1 s of the last player closing, before its linger ends |
| `paused_readers_filling_the_cache_never_stall_players` | Three paused readers' current pieces fill a 4-piece cache; two players still read to the end |
| `a_stale_wait_behind_the_position_is_not_a_backward_seek` | A wait delivered after a newer move, for a piece already read, leaves the reader's position and ranges alone |
| `stale_gen_dropped` | Mismatched generation is ignored |
| `hash_fail_strikes_and_bans` | Ban after 2 sole-source failures. Mixed-source failures only record contributors |
| `snub_and_timeout_rules` | Snub and disconnect timings as in §8 |
| `watchdog_ladder_steps` | Actions at 1, 3, 10 and 30 s, with `Fail` at 30 s ± 0.25 s |
| `watchdog_spares_a_piece_still_arriving_until_the_hard_limit`, `watchdog_counts_the_stall_timeout_from_the_last_block` | A block every 20 s keeps a wait alive until the 300 s hard limit (`hard_limit`); after the last block, `Fail` comes 30 s later (`no_progress`) |

**`store`**

| Test | Pass criteria |
|---|---|
| `claim_commit_filled` | Block goes Empty → Writing → Filled |
| `claim_drop_resets_empty` | Dropped claim returns the block to Empty |
| `duplicate_claim_denied` | Second claim fails |
| `stale_commit_after_reset_fails` | Commit fails after gen + 1 |
| `incremental_hash_equals_oneshot` | Equal to a one-shot SHA1 for in-order and shuffled arrival |
| `hashing_not_evictable` | Eviction skips Hashing |
| `hot_list_then_decommit_after_5s` | Slabs decommitted only after 5 s free |
| `pinned_bytes_counted` | Pinned I/O counts as held |
| `cross_torrent_evict_coldest` | Coldest piece across torrents is evicted |

**`wire`**

| Test | Pass criteria |
|---|---|
| `bep6_codec_roundtrip` | All BEP 6 messages round-trip |
| `piece_fastpath_splits_ring` | Payload split across ring and socket is reassembled |
| `unsolicited_block_limit` | Disconnect after 64 unsolicited blocks |
| `outbox_priority_lanes` | Lane order is respected |
| `handshake_deadlines` | Deadlines from §7 are enforced |

**`probe`**

| Test | Pass criteria |
|---|---|
| `mp4_moov_head`, `mp4_moov_tail_via_mdat`, `fmp4`, `mkv_cues_end`, `webm`, `avi_idx1`, `ts_fallback` | Golden ranges and bitrate within 10% |

**`httpd`**

| Test | Pass criteria |
|---|---|
| `range_rfc9110_examples`, `range_malformed_never_panics`, `if_range_etag`, `multirange_coalesce_or_200` | Correct status and Content-Range |

### 13.2 Property tests and model checking (G)

**`prop_sched_store_model`** drives random events: peers joining, leaving, choking and rejecting; blocks arriving in order, out of order, duplicated or with a stale generation; hash ok and fail; reader open, move, pause and close; clock advance; cap change; cross-torrent eviction. The scheduler is checked against a reference model, and these invariants are checked after every step:

| Invariant | Rule |
|---|---|
| I1 | payload ≤ cap, plus 1 piece only for Critical |
| I2 | Only verified pieces are published |
| I3 | Hashing pieces and protected ranges are never evicted, except a verified last-resort victim (§6 victim 4) for a critical piece |
| I4 | Liveness: a wanted block held by an unchoked peer that has slots is requested in the same turn (memory full counts only when no victim is left, a last-resort one included for a critical piece; for a piece only paused readers want, memory with no headroom is full while any reader is open; a piece on parole is wanted only from the peer `solo_blocked` leaves it to, §7) |
| I5 | Per-peer bytes on the wire ≤ depth + 8 critical blocks |
| I6 | Generation is monotonic per piece |
| I7 | No Request to a peer that lacks the piece; never the same block twice to one peer |
| I8 | Duplicate bytes ≤ bucket + burst |

**loom (G):**
- `loom_claim_two_writers_and_reset`
- `loom_publish_evict_vs_reader`
- `loom_waiter_register_recheck_no_lost_wakeup`
- `loom_slab_return_on_last_drop`

**Miri (G):** `miri_store_unsafe`.

**cargo-fuzz (N, 30 min per target):** frame decoder and BEP 6, ut_metadata assembly, bencode, magnet, Range header, probers. Any crash or OOM blocks a release.

### 13.3 Deterministic simulation (G)

`testkit::sim` runs the real `Scheduler` with no tokio: 1,000 seeds per PR and 100k nightly. Parameters (rate, RTT and jitter histograms) are calibrated from per-peer traces recorded by real `bench` runs.

| Scenario | Pass criteria |
|---|---|
| `sim_seek_storm` | Seek p50 and p90 at the §12 sim targets; CI fails on a regression over 10% against the in-repo golden values |
| `sim_dup_pct` | Duplicate share within target |
| `sim_large_pieces_small_cap` (16 MiB pieces, 32 MiB cap) | Sustains playback and meets the large-piece seek target |
| `sim_parallel_large_pieces_small_cap` (16 MiB pieces, 32 MiB cap) | Reaches ≥ 4 parallel partials and delivers all four reads |
| `sim_fifo_peers_ignore_cancel` | Waste ≤ 5% |
| `sim_zero_holders_fails_in_bound` | Fails within stall_timeout + 1 s |
| `sim_hol_connected` (116 slow peers at 0.1–0.4 MB/s, 4 fast seeders connected last, 64 MiB, no peer cap) | Read over t = 10–30 s ≥ 70% of the fast seeders' rate; no wait over 1.5 s after t = 10 s; < 60 partial pieces after t = 10 s; dup ≤ 5%; over five seeds, the fast seeders' mean use ≥ 65% on each and ≥ 70% overall |
| `sim_hol_desktop` (80 slow connected at the 80-peer cap; a book of 120 slow peers, a quarter unreachable, and 4 fast seeders anywhere in it, every seeder PEX-claimed; 150 s) | ≥ 3 fast seeders connected by 90 s, none dropped, each ≥ 80% used while connected; read over 90–150 s ≥ 60% of their rate; turnover settles (slow drops in the last 30 s ≤ a quarter of those in the first 30 s after probation); never over cap + `replace_dials` peers |
| `sim_hol_tv` (TV profile: 40-peer cap, 32 MiB, one hash thread; a book of 60 slow peers and 3 fast 3–5 MB/s seeders, as above; 120 s) | ≥ 1 fast seeder connected by 100 s, none dropped, each ≥ 80% used; read over 100–120 s ≥ 50% of their rate; no 5 s window under 1.5 MB/s after 75 s |
| `sim_long_tail_tv` (TV profile, 40-peer cap, 192 MiB, 4 MiB pieces, a 55 Mbit/s player; of every 100 peers 80 give 20–120 kB/s, 15 give 120–400 kB/s, 4 give 0.5–1.2 MB/s, one 2–4 MB/s; 300 in the book, a quarter unreachable; 900 s) | Read over the last 300 s ≥ 98% of the bitrate and over the run ≥ 90%; ≥ 10% more read than with `slow_share_bytes`, the idle pace, the ahead test, `unproven_ratio` and `slow_start_drain` off (the 1.1.0 scheduler); stalled ≤ 60 s; ≤ 6 slow drops in the last 120 s; never over cap + `replace_dials` peers |
| `sim_cold_start_tv` (TV profile, 64 MiB bursting to 128 MiB, 4 MiB pieces behind the Wi-Fi downlink model; 5 of 30 peers at the start and the rest connecting over 8 s, 22 of them at 30–200 kB/s; the first 24 MiB, then four 24 MiB seeks, 2 s after each read; 15 seeds) | Clean, every read completes; mean start at most 0.92 of `unproven_ratio` and `slow_start_drain` off, seeks no slower (2%), no more duplicates (0.5 points) |
| `sim_auto_buffer_tv` (TV profile bursting to 128 MiB, 180 s, seeds 1–8; Auto against a fixed 10 s: `cold_start_tv` with a 2.5 and an 8.6 MB/s player, `slow_swarm`, `long_tail_tv`) | Clean; where the swarm keeps up, Auto starts at least 15% sooner with no more early stalls (first minute of play); on `long_tail_tv` early stall time at least 10% lower |
| `sim_uniform_slow_capped` (30-peer cap, every peer 0.2–0.4 MB/s) | Turnover costs ≤ 5% of the read and no more waiting than with turnover off |
| `sim_seek_tv`, `sim_seek_tv_open`, `sim_seek_desktop` (§8 "Seeks on slow swarms") | Every seek completes on seeds 1–9 with the seek switches on and off; mean p50 and p90 at most a set share of the switches-off run's (TV closed: 75% and 90%). With `SEEDPIPE_SIM_NO_SEEK_FIXES=1` both runs are switches-off and the share targets are skipped |
| `sim_seek_tv_open_wifi` (`sim_seek_tv_open` behind the Wi-Fi downlink model, TV burst ramp) | Every seek completes on seeds 1–9, as shipped and with the read-ahead gate and the burst gates off; mean p50 and p90 at most 80% and 85% of the gates-off run's, the download at most 70%; seed 1 against its golden values |
| `sim_seek_open_long_reads` (`sim_seek_tv_open` reading 32 MiB per seek, TV burst ramp) | As above, mean p50 at most 85% of the gates-off run's, and the chain of 16 seeks (the player's buffer fill) at most 3% longer |
| `sim_chunked_closed_ranges` (the `seek_tv` swarm read by a 1.5 MB/s player in back-to-back closed 2 MiB ranges, seeds 1–6) | With the seek switches at most 1 s more stall time in total than without, and at least 95% of the bytes read |
| `sim_paced_tv_bursty` (TV profile, a 2.5 MB/s player on 8 seeders at 1.25 MB/s that all stall for 15–30 s at a time, TV burst ramp, seeds 1–6) | Clean, no Fail; with paced demand at most half the stall time of the burst without it |
| `legacy_switches_reproduce_0_7_0` | With every fast-seeder switch off, three rate-mixed runs match the 0.7.0 reports byte for byte |

The randomized seeds run in `crates/testkit/tests/sim_seeds.rs` (`SEEDPIPE_SIM_SEEDS`, `SEEDPIPE_SIM_SEED_BASE`, and `SEEDPIPE_SIM_SEED` for one seed). Seeds run in parallel, one per CPU (`SEEDPIPE_SIM_THREADS`), and the dev profile builds `seedpipe-sched` and `seedpipe-testkit` at `opt-level = 2` with debug assertions kept, because every event re-checks all invariants: the 50 seeds take about 3 minutes in a debug build (they took about 4 hours unoptimised and serial).

Capped scenarios (`Scenario::peer_cap`) model the connector: a standby pool joins below the cap, and at the cap up to `replace_dials` pool peers join while the scheduler reports replaceable peers, seed-hinted peers first; a slow-dropped peer returns to the pool after 600 s. A dial to an unreachable pool peer holds its dial slot for 3 s, then the peer waits 60 s and loses its seed hint, as in the book. The hol pools give every seeder the PEX claim, not only the fast ones, so turnover has to find the fast seeders by trying peers: convergence is bounded by the share of fast seeders in the book and the drop pace. Without a cap nothing changes, so the other scenarios and their goldens are unaffected. The hol reports add three lower-is-better golden metrics: `throughput_shortfall_pct` (the read against what the fast set offers), `head_wait_p90_ms` and `peak_verified_ahead_mib`.

`scenarios::slow_swarm` models the Android TV case: a 2.5 MB/s 4K stream from twelve seeders, two moderate and ten slow (about 3.2 MB/s nominal, nearer 2.8 MB/s once every other peer chokes now and then), with long latency spikes. It is not a gate. The ignored `slow_swarm_explore` test prints stalls, stall time, bytes read and duplicates for each seed and cache size (`SEEDS`, `CAPS` in MiB; `LEGACY=1` runs the 0.7.0 rules for comparison). Over seeds 1–120 at 32 and 64 MiB the fast-seeder rules stall 6.9% longer in all than 0.7.0 (690 against 646 s over 240 three-minute runs) and read 0.1% less; single seeds vary both ways by several seconds.

### 13.4 Fake-swarm integration (G, under 3 min)

Loopback TCP and uTP seeders are built on our own `wire`, with faults injected through `FaultyConn` and a tracker stub. DHT is off.

| Test | Pass criteria |
|---|---|
| `it_bytes_exact_random_ranges` (500 ranges, multi-file, 16 KiB–16 MiB pieces) | SHA256 equal to the source |
| `it_bytes_exact_random_ranges_small_caches` (1 MiB, 512 KiB and 256 KiB caches) | Bytes exact, no stream stalls |
| `it_concurrent_readers_in_small_caches` (2 and 3 whole-file streams at once, 512 KiB to 2 MiB caches) | Bytes exact, no stream stalls |
| `it_seq_90pct_capacity` | ≥ 90% of link capacity |
| `it_4_readers_fair` | Each within 15% of its fair share |
| `it_corrupt_peer_dropped_bytes_correct` (a corrupt and a good seeder) | Corrupt seeder dropped, bytes still correct |
| `it_ban_spares_a_good_peer_on_the_same_ip` (a corrupt and a good seeder on 127.0.0.1; the good one answers only after the ban) | Bytes exact; only the corrupt seeder banned |
| `it_all_choke_then_one_returns` | No stall beyond reconnect |
| `it_socket_flap_recovers` | Recovery ≤ 5 s |
| `it_40_streams_plus_head_storm` | Downloads never stop |
| `it_head_sends_zero_requests` | Zero requests |
| `it_sleep_wake_race_1000` | Exactly one wake, no resurrection after remove |
| `it_paused_reader_allows_sleep` | Torrent reaches Asleep |
| `it_moov_tail_prefetched` | Tail is fetched before the player asks for it |
| `it_error_after_headers_resets` | Connection reset, never a clean EOF |
| `it_actor_panic_restart_serves_correctly` | Correct bytes after restart |
| `it_no_task_leak_after_remove` | JoinSet empty |
| `it_rss_after_sleep` (Linux) | ≤ 20 MiB |
| `it_tls_stream` | Bytes exact over TLS |

### 13.5 Interop (planned G from M1, containers; manual today)

Two or three mainstream BitTorrent clients run as seeders, plus one as a leecher.

| Test | Pass criteria |
|---|---|
| `interop_handshake_ext_utp`, `interop_metadata_fetch`, `interop_upload_correct`, `interop_cancel_reject_stats` | Pass with every container client; per-client cancel and reject statistics recorded |

### 13.6 Real swarm (M/N)

**`bench_ab_reference`.** The scenarios are:
- sequential 400 MB;
- 300 MB from the 60% offset;
- 2 parallel streams;
- 15 seeks at 1 s spacing;
- 15 seeks at 10 s spacing.

Each runs 3 interleaved rounds against the prototype. A change is accepted only if it wins at least 2 of 3 rounds and is no worse than −5% on any metric. Results are saved as JSON under `bench/history/`. Two more legal torrents are tested: an open movie with large pieces and a torrent with small pieces.

**`bench_peer_target_ab`:** 40, 80 and 128 peers.

**`bench_mse_peer_count`:** counts the peers that refuse unencrypted connections.

On macOS, the bench binary is signed with a stable identity so the firewall approves it once.

### 13.7 Soak (N, and before release)

| Test | Pass criteria |
|---|---|
| `soak_24h_fake` (recorded player patterns: head probe, tail jump, seeks, pauses, reconnects; network flap every 2 h) and `soak_4h_real` | 0 panics, 0 wrong bytes, RSS slope ≈ 0 (< 5 MiB/h after warm-up), fd count flat, no stall over 10 s with holders present |
| `soak_tv_2h` (aarch64 Android, tv profile) | Peak ≤ 64 MiB, CPU logged |

### 13.8 Micro-benchmarks (planned: criterion, G; +10% fails CI)

`fill_128p_4r`, `actor_turn`, `write_block_claim_commit`, `hash_16k_per_backend`, `body_poll_hit`, `slab_alloc_free`, `loopback_mb_s_cpu_per_gb`.

### 13.9 Player matrix (release)

Desktop players, an Android TV player and smart-TV native players, over HTTP and HTTPS. Each must start, seek and resume after pause.

The TV app hands playback to an installed player. Its own chooser offers "Just once" or "Always"; the default is kept in the app's preferences and changed under Settings > Playback > Video player ("Ask every time" clears it). The Android TV placeholder package `com.android.tv.frameworkpackagestubs` is never offered. While buffering and on the detail screen the app shows live stream stats (download rate, what the video needs, buffered ahead, peers, peers sending, dials in flight, downloaded, health). MX Player, Just Player and Vimu hand back where they stopped (§11.1); VLC does not.

## 14. Milestones

Each milestone ends with all of its tests green and a benchmark against the targets.

| Milestone | Status | Scope | Exit |
|---|---|---|---|
| M0 | Complete (`4d0b92e`) | `types`, `sched`, `testkit::sim` | All unit, property and sim tests for `sched` pass; sim seek p50 ≤ 0.20 s for two cold pieces and ≤ 0.15 s for other seeks, overall p90 ≤ 0.25 s; `fill` p99 ≤ 5 µs |
| M1 | Closed (`e1c2282`) with two open items: interop re-run, Ubuntu warm p50 1.543 s | `wire`, `discovery`, metadata fetch, socket supervisor | Wire unit tests and fuzzers pass; interop passes against the containers; real-swarm metadata p50 ≤ 1.5 s with a warm DHT |
| M2 | Complete | `store`, engine actor, hash pool, `httpd` (HTTP), `stream`, `info` | Loom, Miri and fake-swarm integration pass; loopback ≥ 150 MB/s; cache-hit TTFB ≤ 2 ms |
| M3 | Deferred | Real-swarm tuning, keep-warm, `bench` A/B | Every §12 speed and RAM target met over 3 interleaved rounds; peer target and MSE priority decided from data |
| M4 | Complete | Lifecycle sleep/wake, NetMonitor, watchdog ladder, TLS, API, `serve`/`add`/`ls`/`rm`/`doctor`, tv profile, Android aarch64 and armv7 builds in CI, optional persistence module (§11.1) | Network-change and sleep tests pass; TV-box smoke passes; tv peak ≤ 64 MiB |
| M5 | Planned | Full probers and pinning, the soaks, player matrix | All soaks pass; release candidate; first tagged release |

M4 started with torrent sleep/wake. In three macOS release-binary HTTP tests, each 400 MiB read was verified against the local fixture. Process footprint reached 13.5–14.1 MiB in 3.63–3.68 s after the read closed. A new request reconnected to known peers and returned the first body byte in 62–64 ms. The 1,000-open race confirmed one rediscovery after wake and terminal removal, and a separate test verified that a paused reader can sleep and resume at its prior offset. See `bench/history/20261128-m4-macos-sleep.tsv`.

The network-change integration test stalled an active stream, changed its discovery source, and verified that the same reader resumed and returned the original bytes before the watchdog re-announced. A local DHT test verified rebootstrap on the network signal. An HTTP watchdog test verified a truncated body when the terminal deadline expires. The desktop smoke test exercised `serve`, `add`, `ls`, file listing, `rm` and SIGTERM. The release binary streamed 400 MiB over HTTPS with certificate and token checks, verified the SHA-256, and reached 34.88 MiB peak process footprint with the TV profile on macOS.

On the RT-G2 running Android 14 with a 32-bit ARM userspace, the armv7 release served verified 400 MiB ranges over HTTP and HTTPS. Across three device runs, peak memory was 40.55 MiB PSS and 41.70 MiB RSS. In the reclaim run, RSS reached 17.59 MiB in 3.16 s and the first byte of a wake seek arrived in 180 ms. The test used temporary loopback ports. See `bench/history/20261128-m4-rtg2-memory.tsv`.

The shared Android build script produced both Android release binaries locally, with ELF headers confirming ARM32 and ARM64. `.github/workflows/android.yml` uses that script for both targets. That workflow has not yet run on hosted runners. The persistence module is described in §11.1. Resume M3 tuning from the open items below.

M0 verification passed the release workspace suite, all seven preset simulations and all 50 randomized seeds at the 19 s wait limit. The seek storm completed all 24 seeks with 182 ms p50 for two cold pieces, 135 ms p50 for other seeks and 218 ms overall p90. The `fill` benchmark measured 1.00 µs p99.

M1 local verification passed wire and discovery tests, socket recovery, and tracker-to-metadata retrieval. Transmission 4.1.0 beta 2 and qBittorrent 5.1.0 passed TCP and uTP interop. Each client delivered the in-flight block in the immediate-cancel test and sent zero rejects. A separate qBittorrent leecher received the complete 2 MiB fixture from Seedpipe and verified it byte for byte.

In five public-swarm runs per fixture, metadata retrieval had a p50 of 2.580 s for Debian and 6.487 s for Ubuntu. One Ubuntu run reached the 20 s timeout and is counted as the slowest sample. Both swarms missed the 1.5 s target. The probe measures discovery, connection setup, and metadata transfer together.

In a follow-up with three interleaved runs per discovery mode and fixture, tracker plus DHT and DHT-only p50s were 2.333 s and 2.567 s for Debian, and 5.646 s and 5.826 s for Ubuntu. One tracker-assisted Ubuntu run reached the 20 s timeout.

An experiment combined separate handshake slots with four metadata requests in flight per peer. In five interleaved runs per fixture and variant, Debian p50 moved from 2.046 s to 2.613 s and Ubuntu p50 moved from 5.616 s to 8.770 s. The experimental build timed out once on Ubuntu. The original request behavior was restored and the opt-in stage timings were kept.

With the original request behavior restored, five timed runs per fixture measured 1.988 s p50 for Debian and 5.726 s for Ubuntu. One Debian run reached the 20 s timeout before discovering an address. One Ubuntu startup attempt failed to bind a socket before timing began and was repeated. For the first usable peer in each successful run, the basic and extension handshakes together took 22–277 ms. Debian took about 1.1 s to discover an address on each successful run. Ubuntu spent a median 3.671 s from the first usable handshake to verified metadata.

Five paired attempts at the same Debian magnet with trackerless discovery had three timeouts on a fresh DHT instance and one on the reused instance. The reused fetch p50 was 1.679 s. Repeating the same info hash can benefit from both routing state and previously discovered peers.

A review pass then changed metadata retrieval and the wire layer:
- Metadata workers now keep up to four ut_metadata requests in flight to a proven peer and top up as each response arrives, instead of waiting for a whole batch.
- Discovery dials 32 candidates at once instead of 8.
- A hash mismatch no longer ends the fetch. A single contributor is dropped. With several contributors, each one is retried alone until the bad peer is found.
- Peers advertising a size that fewer peers agree with release their slots.
- Discovery ends with `NoPeers` once the external sources, dials and sessions are all exhausted, and peers learned over PEX are still dialed.
- The DHT announces the listening port.
- `PeerBook` evicts failing entries when full and keeps a bounded FIFO of bans.

In eight interleaved cold-start runs per fixture against the previous build, the p50 moved from 9.010 s to 1.760 s for Debian (p90 2.484 s, three timeouts before and none after). For Ubuntu it moved from 7.812 s to 2.561 s (p90 3.006 s). Both swarms are still above the 1.5 s target. The cold Debian floor of about 1.3 s is DHT bootstrap and first discovery.

Stage timings show that both cold fetches wait for the DHT. Ubuntu's tracker returns one quick peer, which closes at once, and most addresses arrive about 1.0–1.1 s in, when the DHT has bootstrapped. Debian's first address takes 1.0–3.8 s. The §12 target is set against the prototype daemon, whose DHT is already warm when a magnet arrives, so the probe gained `SEEDPIPE_METADATA_WARMUP` to bootstrap before timing starts.

In eight interleaved runs per fixture and mode, the same build measured:

| Fixture | Cold p50 / p90 | 10 s warm-up p50 / p90 |
|---|---|---|
| Debian | 1.940 / 3.631 s | 0.424 / 1.340 s |
| Ubuntu | 2.922 / 4.779 s, one timeout | 1.543 / 1.642 s |

With a warm DHT, Debian meets the 1.2 s §12 target and Ubuntu sits at the M1 line. Ubuntu's 477 KB of metadata is then limited by how fast each peer serves it: three or four peers each answered 8–11 blocks in about 1.5 s, at 350–550 ms per response. Raising the metadata peer limit from 4 to 8 or 12 did not help in eight warm interleaved runs (Ubuntu p50 1.581, 1.712 and 1.702 s), so the limit stays at 4. One warm Debian run in that comparison timed out at 20 s; the previous warm series had none in eight.

The M1 metadata gate is measured with a warm DHT (decided 2026-11-28), matching the daemon setup that §12 compares against. Debian passes it at 0.424 s. Ubuntu is 43 ms over at 1.543 s, limited by per-peer upload speed rather than by seedpipe, and is carried into M3 tuning. Persisting DHT routing state remains a candidate for shortening cold starts.

The 30-minute cargo-fuzz runs (nightly, `-O`, 2 GiB RSS limit, run in parallel) found no crashes:

| Target | Runs | Coverage (edges / features) | Corpus entries |
|---|---|---|---|
| `frame` | 58.7 M | 1007 / 2967 | 813 |
| `metadata` | 41.8 M | 71 / 87 | 9 |
| `metainfo` (bencode and magnet) | 38.6 M | 3913 / 18703 | 4328 |

The `metadata` target saturates quickly because it covers only `MetadataAssembler`. The fetch coordinator, where review found most of the bugs, is covered by unit tests but not fuzzed. (This note also said the workspace was clean under `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --check`; neither stayed true. Today strict clippy is clean and enforced by CI, and so is `cargo fmt --check`; see §1.1.) The `metainfo` target now drives seedpipe's own `Meta::from_torrent` and `Meta::from_info` rather than the leaf crates alone.

The container interop runs above predate the review changes to framing and metadata retrieval, so they should be repeated before M1 is marked complete.

M2 started with the `store` crate: the global slab pool (4 MiB mmap arenas, hot free list, coalesced decommit after 5 s, unmap after 10 s), lock-free block claims with generation checks and late-writer orphans, incremental hashing, zero-copy verified slices, the per-torrent piece table with its evictable LRU, cross-torrent eviction under the turn protocol (§6), and the waiter map. Two adversarial review rounds found three accounting bugs that could exceed the hard cap: a pool eviction racing a recycled release, a late writer's slab briefly uncounted, and a stolen piece's release being recycled. They also found whole-piece pinning by small frames, a lost LRU entry, an arena leaked by an allocation race, and locks on the commit path. All are fixed, and each has a regression test. The `store` tests (26, including a property test of the accounting) and the five loom models (two writers vs reset, publish/evict vs reader, waiter register vs publish, last-drop slab return, pool steal vs actor turn) pass. Miri found no undefined behaviour in the unsafe paths (claims, slab cells, slices, arena memory), using the heap arena backend since Miri cannot run mmap.

The engine, HTTP surface and CLI followed:
- The `engine` crate: the torrent actor, peer tasks with separate read and write loops, a shared hash pool, file readers and the facade. The facade also handles magnet, info-hash and `.torrent` links, uses the DHT and trackers, and accepts inbound peers over TCP and uTP on one port.
- The `httpd` crate: `GET`/`HEAD /stream/{ih}/{file}[/{name}]` with RFC 9110 ranges and If-Range. HEAD is answered from metadata, and an error after the headers resets the connection.
- `seedpipe info` and `seedpipe stream`.

Fake-swarm results:
- Exact bytes for 60 random ranges over a multi-file torrent with a 2 MiB cache.
- A corrupt peer is dropped while the bytes stay correct.
- Seek-by-reopen with a full cache: p50 2 ms, max 7 ms.
- Loopback throughput of about 1.7 GB/s with 20 seeders (target ≥ 150 MB/s).
- Cache-hit TTFB of p50 0.05 ms and p99 0.12 ms (target ≤ 2 ms).

The seek-by-reopen test found that a closed, lingering reader kept its window protected, so the next reader waited out the 3 s linger. That was fixed in the scheduler (§8, continuation test), and the 16 MiB-piece simulation now runs without stalls: seek p50 674 ms, with peak memory at the cap instead of 16 MiB over it.

Against the public Debian swarm, a cold `seedpipe stream` first missed half its 1 MiB ranges by 30 s. It dialed TCP only, announced port 0, and accepted no inbound peers. With the listener, uTP dialing and the real port, eight cold runs all completed, with the first peer about 0.25 s after the stream opened and 1 MiB in 0.17–3.25 s (median about 0.3 s).

A review of the HTTP surface and networking found that bans were keyed by `ip:port`, so a banned peer could reconnect inbound from a new port. Bans are now by IP and also checked on accept. (Later, a corrupt loopback seeder banned by IP before a good one on 127.0.0.1 connected stalled a Windows CI test: bans of peers we dialled are by listen address again, and fold into an IP ban after 3 of one IP, §7.) Pending inbound handshakes are capped at 64, shutdown now stops the DHT, and the HTTP server enforces the §11 limits: 256 connections, a 10 s header read (which also closes idle keep-alive connections), and an abort after 300 s with no write progress.

The last three M2 items then landed:
- **Auth.** The `Authenticator` seam has `NoAuth` and `TokenAuth`. A token is accepted as `Authorization: Bearer` (the scheme is case-insensitive), as `X-Seedpipe-Token`, or as `?token=`. It is compared in constant time, an empty token admits nobody, and `/healthz` stays open. `stream --token` (or `SEEDPIPE_TOKEN`) puts the token in the printed URL.
- **Pause.** A reader whose player has not asked for the next frame for 30 s is reported Paused, and its next poll resumes it. A reader that is waiting for data is not idle.
- **Redial.** The connector keeps a `PeerBook` and keeps the torrent near its peer target. A failed dial or a dropped peer is redialed after a backoff that doubles from 1 s to 60 s (at most 4 s after a timed-out dial that nothing else waited for, §10). Only a connection that lasts 30 s resets that backoff, so a peer that hangs up right after the handshake is not redialed every few seconds.

Review of these items also fixed dialing past the target, a lost close notice, and an inbound connection from a connected peer's address triggering a redial (close notices now cover only outbound connections).

Lifecycle, NetMonitor and the API routes are M4.

### M3 progress (real-swarm tuning)

`bench/ab.sh` runs the interleaved A/B of §13.6 against the frozen prototype (`../silo-rs`): fresh processes, alternating order, the Ubuntu 26.04.1 live-server ISO (2.8 GB, 256 KiB pieces) by magnet, and a 64 MiB cache. Each run measures:
- sequential 400 MB from 0 and 300 MB from the 60% offset;
- two parallel 150 MB streams;
- the first MiB at 5 fixed points, 15 seeks 1 s apart, and 15 seeks 10 s apart;
- peak and idle RSS and footprint, and CPU.

Results go to `bench/history/`. `bench/seek_idle.sh` diagnoses seeks after idle.

The first A/B showed the sequential rate at about a third of the prototype's. The simulator reproduced it with a flat-out reader on a real-swarm mix (new scenario `sim_seq_download`: one 25 MB/s peer, one 7 MB/s peer and slow peers with long RTTs). It got 6 MB/s of the roughly 38 MB/s offered, and the fast peer was used at 8%. Four scheduler causes were fixed:
- **Deadlines.** A flat-out reader never yields a playback sample, so deadlines were computed at the 1 MB/s default. A position-advance rate (EWMA, τ = 3 s) now sets the deadline rate and the urgent horizon.
- **The slow rule** compared a peer's single-block eta with the lowest-latency peer, so a 25 MB/s peer at 210 ms counted as slow next to a 0.7 MB/s peer at 40 ms. Now a peer skips a block only if its eta misses that block's deadline while another holder would meet it. I4 checks it at the same deadline.
- **Depth.** Depth followed the measured rate, which falls whenever we have nothing to ask, so a fast peer's pipe shrank (64 → 6 blocks). Depth and eta now use the larger of the live rate and a windowed-max bandwidth (two buckets that rotate on arrivals only), so idle time no longer erases a peer's shown capacity.
- **"Ignores Cancel"** counted blocks that were already in flight, which halved the depth of fast peers. A cancelled block now counts only if it arrives more than a round trip after the Cancel.

The simulator went from 6 to 22–24 MB/s. The slow-rule scan uses the two fastest snapshots first. The fill probe now measures about 5 µs per call, because peers keep room: when the swarm has more capacity than the readers need, that is spare capacity, not lost work. The BlockDone turn fell from 240 to 20 µs at p99.

Real-swarm work:
- **Peer supply.** About 95% of dials to the swarm's addresses fail (peers behind NAT), and we had no inbound peers. The engine now maps its port with UPnP (`--no-upnp` to disable).
- **Discovery poke.** The ladder's `Discover` now re-announces and clears redial backoff, at most every 30 s.
- **Peer target.** An A/B of 128 peers with 96 dials against 80 peers with 32 dials lost the sequential and offset reads in 2 of 3 rounds and the parallel streams in all 3, so the defaults stay.

The 3-round A/B with all fixes, medians against the prototype:

| Metric | seedpipe | prototype | §12 target |
|---|---|---|---|
| sequential 400 MB | 11.4 MB/s | 25.0 | ≥ 47 |
| 300 MB from 60% | 21.7 MB/s | 19.6 | ≥ 40 |
| 2 parallel streams | 4.6 MB/s | 19.6 | ≥ 40 |
| seeks 1 s apart, p50 / p90 | 0.26 / 0.80 s | 0.71 / 1.06 | ≤ 0.30 / 0.80 |
| seeks 10 s apart, p50 / p90 / max | 0.34 / 0.96 / 1.52 s | 0.76 / 1.41 / 1.41 | ≤ 0.30 / 0.80 / 2.0 |
| peak footprint | 78 MB | 184 | ≤ 96 |
| CPU | 17 s | 130 | |

seedpipe now wins every seek measure, the offset read, peak memory and CPU. It still loses sequential and parallel throughput, which vary a lot between rounds on this swarm (parallel 1.0–7.0 MB/s).

**Critical-block stalls.** The live status line (`stream` now shows per-stream position, rate and waiting time) showed a flat-out stream stuck 10+ s at a time with the cache full of verified pieces ahead. A per-stream dump at `-vv` (where resident pieces sit, and every request for the first missing block) showed the cause: the last blocks of the critical piece sat at an 8 KB/s peer. Checking each candidate cause in turn found five mechanisms; all are fixed:
- **Claim held for the whole payload.** The engine claimed a block when its frame header arrived and held it through the read (up to the 30 s message timeout), so every faster copy landed as a duplicate. It now reads into scratch and claims on completion: the first copy to complete wins.
- **Widened duplicates stopped at the first block.** The stalled reader's dup pass gave up at the first block without a holder, so the rest of the piece stayed on the slow peer. It now covers every missing block, runs before the critical push once each block has a first request, re-arms late-dup timers when no holder has room, and its budget keeps a floor (5% of 1 MB/s) while a reader is stalled.
- **The slow rule had loopholes.** It judged a piece by one block, exempted deadlines past 10 s, and when nobody met a deadline let slot order decide. It now judges the whole piece, has no horizon, and when nobody meets a deadline a peer at least 4× faster (and 1 s sooner) gets it. It reads only the 100 ms snapshots, so the fill and I4 agree.
- **Depth.** Unsnubbing a sampled peer restarted slow start (depth 8), and the watchdog boost (+8) went to readahead: an 8 KB/s peer held a whole piece. Unsnub keeps the BDP depth; the boost applies to critical and duplicate work only.
- **Advance rate.** A player draining memory advances at RAM speed; the sample is clamped to twice what the swarm supplies.

Flat-out curl on the real swarm: 2.25 GB in 50 s (about 45 MB/s), no stuck stream; before, 0.25–0.5 GB with repeated 10 s stalls. In the sim, sequential download is unchanged (22.9 MB/s) and `sim_dup_pct` seeks improved (p50 553 → 325 ms, p90 1025 → 381 ms).

The 3-round A/B after these fixes (`bench/history/20261128-205142`), medians (min–max):

| Metric | seedpipe | prototype | §12 target |
|---|---|---|---|
| sequential 400 MB | 19.2 MB/s (15.3–22.8) | 22.7 (16.1–30.5) | ≥ 47 |
| 300 MB from 60% | 12.1 MB/s (10.6–26.8) | 17.7 (12.2–19.6) | ≥ 40 |
| 2 parallel streams | 12.7 MB/s (11.3–25.3) | 15.0 (14.0–18.8) | ≥ 40 |
| first MiB at 5 points, p50 / max | 0.51 / 1.04 s | 0.80 / 1.28 | |
| seeks 1 s apart, p50 / p90 / max | 0.22 / 0.37 / 1.25 s | 0.57 / 1.12 / 1.51 | ≤ 0.30 / 0.80 / 2.0 |
| seeks 10 s apart, p50 / p90 / max | 0.42 / 1.26 / 1.48 s | 0.79 / 1.46 / 1.88 | ≤ 0.30 / 0.80 / 2.0 |
| peak footprint | 77 MB | 189 | ≤ 96 |
| idle footprint | 74 MB | 38 | |
| CPU | 15.5 s | 136 | |

Sequential and parallel throughput went from about half the prototype's (and a quarter for parallel) to within the round-to-round spread; both engines are far from the §12 targets on this swarm, which the curl run shows is not the swarm's limit.

**Sequential ramp and cache admission.** In a 400 MiB read after a 20 s warm-up, cached bytes drove the playback-rate estimate high enough to mark the rest of the file urgent. Partial pieces spread ahead of the reader and stayed protected. At about 100 s, 445 partial pieces and 87 verified pieces occupied the 64 MiB cache, with only 6 requests on the wire against 330 blocks of scheduler depth. Capping playback-rate samples and the urgent range stopped this buildup. In the follow-up trace, the same read averaged about 7.8 MB/s and left no partials. The review bounded urgent work by each reader's window, with a small-cache minimum limited by its share of the cache. Critical work retains its separate reservation.

The two traces below used the 32-dial setting before the transport limit was raised. Depth is the sum of per-peer request limits. The wire count includes critical requests allowed above those limits. Times are approximate seconds after the range opened.

| Time | Build | Live / unchoked peers | Window | Wire / depth | Partial pieces |
|---|---|---:|---:|---:|---:|
| 5–6 s | Before | 11 / 9 | 19 MiB | 376 / 226 | 39 |
| 5–6 s | After | 11 / 9 | 19 MiB | 236 / 248 | 25 |
| 10–11 s | Before | 9 / 9 | 48 MiB | 149 / 147 | 30 |
| 10–11 s | After | 9 / 9 | 19 MiB | 125 / 111 | 28 |
| 40–41 s | Before | 12 / 12 | 48 MiB | 367 / 378 | 281 |
| 40–41 s | After | 14 / 13 | 19 MiB | 151 / 182 | 12 |

**Dial limits.** The scheduler used most of its request depth early in the follow-up run, with about 9–13 unchoked peers. The transport previously allowed only 32 simultaneous TCP or uTP attempts globally. Each raced dial can use two attempts. The limit now scales with the effective dial setting and allows four torrents to dial concurrently at that setting. A torrent's connecting and live peers share its peer target. With the default target of 80, the 96-dial setting permits at most 80 concurrent dials before accounting for live peers. Failure counts at `-vv` report the final transport or handshake outcome. NAT and MSE attribution requires separate evidence.

In the separate idle peer ramp, the successful 32-dial run reached 25 live peers and the two 96-dial runs reached 26–33 after about 40 s. Across the three prototype runs, its API showed 44–68 live and 60–84 connecting as the first range opened, 50–77 live at about 5 s, and 55–89 at 10 s. The prototype uses a 40 MiB single-stream window and a per-peer limit of 128 outstanding requests, reduced to the peer's advertised limit when lower. The API measures peer state. The prototype's actual request occupancy is unavailable. The live-peer samples are from separate swarm starts.

**Dial-setting comparison.** The three-round run in `bench/history/20261128-215557.tsv` used the handoff build with the cache-wide urgent bound. It held the seedpipe peer target at 80. Medians below use completed transfers. One 96-dial run timed out during metadata resolution and produced no transfer result.

| Metric | 32 dials | 96 dials | Prototype |
|---|---:|---:|---:|
| Completed rounds | 3/3 | 2/3 | 3/3 |
| Sequential 400 MiB (MiB/s) | 21.2 | 8.1 | 28.9 |
| Sequential 300 MiB at 60% (MiB/s) | 18.7 | 5.9 | 21.1 |
| Two parallel streams (MiB/s) | 22.9 | 7.9 | 19.8 |
| Seeks 1 s apart, p50 / p90 (s) | 0.09 / 0.27 | 0.22 / 0.31 | 0.74 / 1.06 |
| Seeks 10 s apart, p50 / p90 (s) | 0.29 / 0.85 | 0.38 / 0.91 | 0.74 / 1.01 |
| Peak footprint (MiB) | 76 | 82 | 180 |
| Idle footprint (MiB) | 72 | 75 | 19 |

The reviewed build repeated the 400 MiB read in three rounds with fresh processes and rotated engine order (`bench/history/20261128-224520-sequential.tsv`). Each arm waited for a connected peer, warmed for 20 s, and had to return HTTP 206 with all 400 MiB. All nine arms completed.

| 400 MiB throughput (MiB/s) | 32 dials | 96 dials | Prototype |
|---|---:|---:|---:|
| Round 1 | 18.9 | 27.4 | 28.4 |
| Round 2 | 19.6 | 16.1 | 25.8 |
| Round 3 | 32.2 | 21.5 | 27.7 |
| Median | 19.6 | 21.5 | 27.7 |

Before the range opened, seedpipe had 18–23 live peers at 32 dials and 25–35 at 96. The prototype had 49–61 at the start of the read. The default stays at 32 dials. It won two of three paired sequential rounds on the reviewed build and both paired rounds across all three throughput scenarios in the broader comparison. The 47 MiB/s sequential target remains open.

**Matched-peer sequential test.** Both engines read the same 400 MiB range from a synthetic 512 MiB torrent with 256 KiB pieces and a 64 MiB cache. Each fresh process started with all eight local seeders connected. The fixture offered 56 MiB/s in aggregate and held each request for at least 50 ms before serving it. The uniform profile used eight 7 MiB/s seeders. The mixed profile used 25, 14, 7, 4, 2, 2, 1 and 1 MiB/s. Each profile ran three alternating rounds. All twelve reads returned HTTP 206, the expected range and the expected SHA-256. The seeders sampled outstanding requests and delivered bytes every 250 ms.

| Profile | Seedpipe (MiB/s) | Prototype (MiB/s) | HTTP MiB by 5 s, seedpipe / prototype | Outstanding requests, seedpipe / prototype |
|---|---:|---:|---:|---:|
| Uniform | 54.4 | 39.0 | 268 / 182 | 549 / 1,023 |
| Mixed | 53.8 | 42.3 | 264 / 216 | 538 / 1,023 |

Figures are medians across three rounds. Outstanding requests are counted at the seeders from receipt to response or cancellation. All eight peers stayed connected throughout. At 1 s the seeders had sent similar amounts to both engines (43–48 MiB for seedpipe, 51–53 MiB for the prototype). By completion, seeders had sent about 1.02× the HTTP payload for seedpipe and 1.32–1.41× for the prototype, including any readahead still in flight at the final sample. Results and time series are in `bench/history/20261128-matched-peers.tsv` and `bench/history/20261128-matched-peers-ramp.tsv`.

With eight warmed peers holding every piece, seedpipe exceeded 47 MiB/s in all six reads and finished ahead of the prototype in each pair. Those conditions isolate the scheduler from peer acquisition and piece availability. The public-swarm target remains open.

**Staggered peers and partial availability.** `bench/matched_peers.py` now holds the fixture. It adds three profiles, and all five ran for three alternating rounds (2026-11-29, `0489b96` binaries):
- **arrival**: eight 7 MiB/s seeders. Seeder *i* accepts the connection but holds back its handshake until 0.5·*i* s after the torrent is added. The clock starts at that point, so connection setup counts against the read.
- **late_unchoke**: all eight seeders are connected before the read, and seeder *i* unchokes 0.5·*i* s after the read opens.
- **sparse**: seeders at 14, 7, 7, 7, 7, 4, 2 and 1 MiB/s. Each 2 MiB run of pieces has one to three holders drawn from a fixed seed. A lone copy is always on a 7–14 MiB/s seeder, and every 16th run is held only by the 4 MiB/s seeder.

The fixture's own ceiling is 45.0 MiB/s for both staggered profiles, from supply arriving over 3.5 s. For sparse it is 47.6 MiB/s, computed by max-flow over the holders.

| Profile | Seedpipe (MiB/s) | Prototype (MiB/s) | HTTP MiB by 5 s / 10 s, seedpipe | HTTP MiB by 5 s / 10 s, prototype | Seeder bytes / HTTP bytes, seedpipe / prototype |
|---|---:|---:|---:|---:|---:|
| Uniform | 54.4 | 36.8 | 268 / 400 | 192 / 362 | 1.02 / 1.50 |
| Mixed | 54.1 | 41.4 | 266 / 400 | 216 / 400 | 1.02 / 1.36 |
| Arrival | 43.1 | 29.7 | 159 / 400 | 130 / 299 | 1.02 / 1.57 |
| Late unchoke | 43.2 | 5.9 † | 162 / 400 | 90 / 263 | 1.02 / 4.41 |
| Sparse | 36.8 | 25.4 | 168 / 364 | 143 / 216 | 1.06 / 1.13 |

Medians of three rounds. † Two of the prototype's three late-unchoke reads stalled for 30 s with no body bytes and were cut off. They count at the rate reached before the cutoff. While its HTTP body stalled, the seeders sent it 4.4–4.8× the payload. Single-round smoke runs before this series caught the same prototype stall once in each staggered profile. Seedpipe completed and verified all 15 reads and won every pair.

- **Staggered peers are not a seedpipe problem.** Both staggered profiles finished in 9.2–9.4 s, within 6% of the fixture's 8.89 s floor. Seedpipe sent its first request to a newly usable seeder in a median 1–130 ms (arrival) and 3–48 ms (late unchoke), and used every seeder in every arm.
- **Partial availability is the open gap.** Sparse reached 32.0–36.9 MiB/s, 67–78% of the fixture's ceiling. Round 3 was the slowest at 12.5 s. Seedpipe also requested more redundant data here than in any other profile (1.03–1.06×). The follow-up below raised sparse to 39.4 MiB/s.

Results are in `bench/history/20261129-matched-peers.tsv`, and the 250 ms seeder-side series are in `bench/history/20261129-matched-peers-ramp.tsv`.

**Readahead for download-bound readers.** A bench reader reads flat out, so it never yields a playback sample. Its window stayed at 1 MB/s × 20 s ≈ 19 MiB, and an earlier write-up had recorded that as the "active window". In sparse that range often held nothing for some seeders. A per-seeder idle count, added to the fixture's ramp, showed about one of eight unchoked seeders with no request outstanding on average, and up to five at once. In uniform it was 0.1. Download-bound readers now get a readahead extent sized at their consumption rate (§8). Three rejected variants:
- **Advance rate for every reader.** Seek p90 in the cancel-ignoring FIFO simulation went from 210 to 271 ms. Players that refill after a seek advance at 1.4–2.7 MB/s against a 40 MB/s download. Sized at T = 20 s, that still filled the queues of peers that ignore cancels just before the next seek.
- **Clamped advance EWMA.** ρ read about 2 for a reader consuming nearly everything, because samples are clamped to twice the supply and the EWMA starts at zero.
- **No hysteresis.** ρ hovered at 1.5 and the extent flipped between 19 and 48 MiB. Pieces fetched past 19 MiB lost protection, were evicted first and were fetched again (seeder bytes / HTTP bytes 1.10).

Review then found four faults:
- A continuation re-open dropped the consumption state.
- A reader draining cached data never waits, but it could still count as download-bound and take other readers' R2 share.
- Seeks did not restart the estimate.
- One sample spanning a long stall could replace the estimate outright.

The re-run then showed one more: a drain of 30 MiB after a wait exceeded the 19 MiB window and was treated as a seek. The continuation test now uses the extent. Each fix has a unit test that fails without it.

Same fixture and three alternating rounds (2026-11-29). The tested binary is `f41cfed` with the uncommitted scheduler change:

| Profile | Fixture ceiling (MiB/s) | Seedpipe before (MiB/s) | Seedpipe after (MiB/s) | Prototype (MiB/s) | HTTP MiB by 5 s, before / after |
|---|---:|---:|---:|---:|---:|
| Uniform | ~56 | 54.4 | 55.0 | 32.0 | 268 / 272 |
| Mixed | ~56 | 54.1 | 54.0 | 40.2 | 266 / 265 |
| Arrival | 45.0 | 43.1 | 44.4 | 30.0 † | 159 / 176 |
| Late unchoke | 45.0 | 43.2 | 44.4 | 25.3 | 162 / 176 |
| Sparse | 47.6 | 36.8 | 39.4 | 26.0 | 168 / 185 |

Medians of three rounds. † One prototype arrival read stalled and was cut off at 30 s. Seedpipe completed and verified all 15 reads and won every pair. Sparse rounds varied by 0.2 MiB/s, against 32.0–36.9 MiB/s before. Seeder bytes per HTTP byte stayed at 1.00–1.05. The staggered profiles now finish in 9.00–9.07 s, within 2% of their 8.89 s floor. The workspace suite, the eight simulations including the FIFO ignore-cancel golden, the loopback throughput and cache-hit TTFB gates, and the fill benchmark all pass.

The remaining sparse gap, 83% of the ceiling, is routing. Runs held only by the 1 and 2 MiB/s seeders (3 MiB/s together) are still fetched late. Slow peers fill readahead in deadline order, so they spend their capacity on pieces that fast peers also hold. Results are in `bench/history/20261129-readahead-extent.tsv` and `bench/history/20261129-readahead-extent-ramp.tsv`. The ramp's `idle_peers` column is new.

**Cache size on the TV.** On the RT-G2, a larger cache looked worse than the 32 MiB default for a 4K stream. The cause was mostly the restart, not the cache: each cache change restarted the engine, which started with no peers and ramped from 3 to 8 peers over about two minutes. With warmed peers the scheduler was not the bottleneck: every request on the wire was critical work for the head piece. Known peers (§10) now shorten the ramp after a restart, the TV profile's default cache stays at 32 MiB, and `slow_swarm` (§13.3) reproduces the case in the simulator.

**Fast seeders.** On a real swarm of about 80 peers at about 0.2 MiB/s each, the cache sat full of verified pieces ahead of the reader while requests on the wire stayed far below depth, and TorrServer, which keeps about 15 fast seeders, was 2–4× faster. Three causes: no peer was ever replaced for being slow (every peer that delivers holds a piece we lack, so `replaceable` stayed 0 and the first 80 peers to connect kept their slots); at BDP depth a one-block eta does not show bandwidth, so 0.25 MiB/s peers took blocks right at the head; and a head block on a slow peer was rescued only by the stall ladder after a second. The fix (§8): the bandwidth-relative slow rule with peak-hold deadlines, the head rescue, slow-under-demand replacement with seeder-first dialling, and an off-switch for each. New capped-swarm scenarios reproduce the stall (§13.3). Seed 1, release simulator, 0.7.0 → now:

| Scenario | Read | Fast seeders used | Head wait p90 | Max wait |
|---|---|---|---|---|
| `hol_connected` (116 slow + 4 fast connected) | 15.7 → 32.9 MB/s | 19–30% → 75–77% | 630 → 30 ms | 1540 → 890 ms |
| `hol_desktop` (80-peer cap; 4 fast seeders among 124 peers in the book, 150 s) | 16.9 → 25.2 MB/s | never connected → 3 of 4 found by 76 s, 99–100% | 330 → 130 ms | 1390 → 1080 ms |
| `hol_tv` (40-peer cap, 32 MiB; 3 fast seeders among 63 in the book, 120 s) | 8.1 → 9.4 MB/s (seeds 2, 3: 10.8, 11.2) | never connected → 1 of 3 found at 87 s, 99% | 380 → 350 ms | 1360 → 1090 ms |
| `uniform_slow_capped` | 7.8 → 7.8 MB/s (no churn) | (no fast set) | 390 → 400 ms | 730 → 850 ms |
| `sim_seq_download` | 23.2 → 24.2 MB/s | | | |

The verified run ahead of the reader still peaks at 45–49 MiB of 64 in the hol scenarios. That is not a full cache: it shows only while a head-of-line wait holds the reader, and in steady state most of a full cache is pieces already read, evicted on demand (no reservation failed and no turn found the cache full in 108 sim runs). What limits a download-bound reader is how many seconds of its consumption the readahead covers: slow peers cannot finish a piece before its deadline within about 1.2 s, but can within 3–5 s. Two changes follow from it (§6):

- **R2b.** A download-bound reader's readahead extent may use 95% of the cap instead of 80%. 24 seeds against 0.7.0's share: hol_connected +19% read at 32 MiB and +5% at 64 MiB, hol_desktop +2% and +4%, hol_tv +3% and +5%; seq_download, uniform_slow_capped, large_pieces_small_cap and seek_storm unchanged. Single seeds vary more than the change: a null change of under a piece moves hol_desktop at 32 MiB by −10% to +16% per seed, and hol_connected far more.
- **Cache burst.** While a reader is download-bound, the cap grows toward 256 MiB on desktop (128 MiB on the TV) within the memory the platform allows, and comes back 10 s after. hol_desktop 64 → 256 MiB: +25% read in the first 45 s over 12 seeds (min +11.5%), more than a static 256 MiB cap (+20%); hol_tv 32 → 128 MiB: +25% over 120 s; hol_connected +39% (seeds 1–3). On a real swarm (11 December, `--cache 64MiB`) the median peak was 156 MiB footprint on a Mac and 114 MiB PSS with the command-line build on the RT-G2 (0.7.0: 88 and 81 MiB). With the demand gates of §6 (12 December) it is 84 MiB on the Mac (178 MiB for the build before them in the same runs, p = 7e-6) and 86 MiB PSS on the RT-G2 (100 MiB), with sustained download within noise of the build before (Mac 42.6 against 48.5 MiB/s, p = 0.13; RT-G2 11.4 against 10.6 MiB/s, p = 0.51). Together with the other changes, sustained download rose from 15.2 to 37.7 MiB/s on the Mac and from 7.6 to 11.0 MiB/s on the box; the burst's own share of that was not measured apart.

The real-swarm A/B against 0.7.0 and TorrServer ran on 11 and 12 December ([benchmark](vs-torrserver.md)): on 11 December TorrServer sustained more on the Mac (52.3 against 37.7 MiB/s) and sought faster with open ranges on both machines; on 12 December sustained speed was even on both, and with the read-ahead gate the RT-G2's open-range seeks were even with TorrServer's at the median (0.98 against 1.22 s, p = 0.094; TorrServer's tail is shorter), while on the Mac TorrServer still seeks faster with open ranges (0.12 against 0.19 s).

Open items:
- sequential and parallel throughput (the bench's 400 MB read runs right after a 20 s warm-up; the 50 s curl run reaches 45 MB/s);
- repeat the public-swarm idle footprint and seek measurements with M4 sleep/wake enabled;
- seeks 10 s apart miss the p50/p90 targets;
- keep-warm trickle requests;
- 16 MiB pieces on a slow swarm (the first MiB of a season torrent took 17 s);
- the encryption (MSE) peer count;
- the DHT worker can die with `AddrNotAvailable` (seen in the status block's events).

## 15. Changes from the prototype

| Area | Verdict | Reason |
|---|---|---|
| RAM-only cache that returns memory to the OS | **Keep, redone** | The property was measured as good. A 64 KiB slab pool with a time-based hot list replaces one mmap per piece and its page faults. |
| Stream-change wake | **Keep as native** | The actor reacts to events and never polls. |
| keep_peers between streams | **Keep as native** | The Quiet state plus ranked keep-warm. |
| Honest tracker `left` | **Keep, no patch** | We supply the stats provider ourselves. |
| Transient UDP error fixes for uTP and DHT | **Keep, upstream** | Two small patches, generalised by the socket supervisor. |
| Fast metadata | **Keep, improved** | Parallel hedged ut_metadata from several peers. |
| clap CLI, axum Range serving | **Keep, rewritten** | HEAD from metadata, reset on error after headers, zero-copy body. |
| Forked torrent library (session, live state, piece/chunk trackers, storage, file stream, HTTP API) | **Replace** | Its download-to-disk model is the root cause of the measured problems: permanent have bits, per-piece ownership, the global RwLock, a semaphore shared by streams and writes, `block_in_place`, no cancel, 5 s polls. |
| Per-piece ownership with urgent takeover | **Replace** | Block-level EDF, eta-spread critical push and duplication remove ping-pong and steal churn. |
| Fixed 40 MB window, 250 ms eviction task | **Replace** | A bitrate-aware window and synchronous admission make the cap hard and remove the ~5% overshoot. |
| Fixed 128-request window | **Replace** | BDP-sized depth cuts post-seek head-of-line delay. |
| forget_pieces / discard_piece, requeue fix, stream_positions, configurable window | **Drop** | Eviction and generations are now first-class. |
| Per-torrent cap | **Drop** | One global budget. |
| Old crate and binary names, references to other products, copied comments | **Drop** | Code is written fresh with neutral names. |

The frozen prototype binary stays as the A/B baseline in `bench` until M3 parity is reached.

## 16. Remaining risks

**We now own the wire layer and connection management.** Bugs there hit stability directly.
- Mitigations: interop runs (manual today; CI planned, §13.5), fuzzing (manual, §13.2), and the prototype kept as an oracle.

**Cancel handling varies by client.** Some peers ignore Cancel.
- Mitigations: BDP bounds the cost, and per-client statistics adjust depth.

**Verified-only serving bounds seek latency on 8–16 MiB pieces.**
- Mitigations: parallel block fetch and incremental hashing.
- Later: a BEP 52 merkle module. Optimistic serving is not in the default build.

**Without MSE/PE we may get fewer peers.**
- Mitigation: the `mse` feature, built in and set to `prefer` since the runs of December 2026 (§2).

**Sim and real swarms may diverge.**
- Mitigation: the sim is calibrated from real bench traces, and real-swarm A/B results decide.

**Android has platform quirks:** Doze, low fd limits, older madvise semantics.
- Mitigations: limits taken from RLIMIT_NOFILE, a DONTNEED fallback, and on-device soak before support is claimed.

**The TV app is killed in the background, and settings changes restart the engine.** Each fresh start used to wait on trackers and the DHT for peers.
- Mitigation: known peers are saved per torrent and dialled first (§10).
