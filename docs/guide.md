# User guide

**English** · [Русский](guide.ru.md)

How to use the `seedpipe` command line and daemon: one-shot streaming, the library and its commands, the web console, configuration, running as a service, Docker, TLS and tokens, remote access, DLNA for smart TVs, and troubleshooting. To install it (release archives, Homebrew, Scoop, Docker, the TV APK) see [Install](install.md). For the REST API see [HTTP API](http-api.md); for the TV app see [Android TV](android-tv.md). Run `seedpipe --help` or `seedpipe <command> --help` for every flag, default and environment variable.

## One-shot streaming

`info` shows a torrent's files and `stream` serves one:

```bash
seedpipe info /path/to/file.torrent
seedpipe stream /path/to/file.torrent
```

Open the printed URL in your player. The server listens on `127.0.0.1:7373` by default, or on a free port when that one is taken (by a running `seedpipe serve`, say), and stops on Ctrl-C. Both commands accept a v1 magnet, an info hash (40 hex or 32 base32 characters), a local `.torrent` file, an HTTP(S) URL of a `.torrent` (fetched by the CLI, at most 16 MiB), or `-` to read a `.torrent`, magnet or hash from standard input. Quote magnet URIs to protect characters such as `&` from the shell.

```bash
seedpipe stream /path/to/file.torrent --exec 'mpv {url}'
seedpipe stream /path/to/season.torrent --file S01E03
seedpipe stream /path/to/season.torrent --playlist --exec 'mpv {url}'
```

`--exec` splits the command into words as a shell would, so quote a player path with spaces: `--exec '"/opt/My Player/play" {url}'`. On Windows only double quotes group, and backslashes stay path characters: `--exec '"C:\Program Files\VideoLAN\VLC\vlc.exe" {url}'`. `stream` stops when the player exits, except after a command that exits successfully within 5 seconds without reading the stream itself, such as `open -a VLC` or `xdg-open`: that is a launcher which handed the URL to a player, so `stream` keeps serving until Ctrl-C.

`--file` accepts an index from `info` or part of a file name. For a multi-episode torrent, `stream` prompts in natural order (E2 before E10). Without a terminal, it picks the first episode or a clearly dominant large file, not a sample or an extra. `--largest` selects the largest file explicitly. `--playlist` opens the whole series in the player.

Before `--exec` starts the player, `stream` buffers the start of the media (the first file of a playlist) and shows `buffering 42% (Auto: 12 s, 3.1 MiB of 7.5 MiB, 1.2 MiB/s, needs 2.5 MiB/s)`. The rate it needs comes from the container's duration (MKV, WebM, MP4), or from the playback rate once a player reads. If the download cannot keep up, it warns `connection too slow for smooth playback` in red and still waits for the buffer; Ctrl-C stops. By default (`--prebuffer auto`) it waits just long enough for the connection: 3 seconds when the download is clearly faster than the video, longer when it is slower (up to 30, and never more than the memory cache holds), decided again every second as the speed changes; while the container is being probed it shows `Auto: measuring`, and if the container cannot be read it holds 10 seconds. `--prebuffer SECS` buffers a fixed length and `--prebuffer 0` turns it off. With `--print-url`, the URL is printed at once and buffering runs in the background.

While serving, `stream` redraws a live status block on stderr.

- per torrent: peers, download and upload speed, bytes received, cached pieces, bad pieces;
- per open stream: file, position, bytes sent, speed, and whether it is playing, paused, buffering, stalled (over 3 s without data) or stuck (over 10 s), and, when the download falls behind the media rate, `too slow` (red) or `marginal` (yellow) with both rates;
- recent events: warnings and errors, streams opened and closed (the last few, for two minutes).

While the block is on, logs go to `seedpipe.log` in `~/.local/state/seedpipe` (or `$XDG_STATE_HOME/seedpipe`) on Linux, `~/Library/Logs/seedpipe` on macOS or `%LOCALAPPDATA%\seedpipe` on Windows, at info level, or debug with `-v`; `seedpipe` prints the path at start, so `tail -f` it in another terminal for detail. `--log-file PATH` picks another file; `--log-file -` prints logs to the terminal, above the block. With `--exec` (the player owns the terminal) or without a terminal, `stream` prints plain status lines every 10 s and logs to stderr (warnings by default, `-v` info, `-vv` scheduler detail every 5 s). `--quiet` turns the status off. Colours follow [`NO_COLOR`](https://no-color.org); on a Windows console that cannot show escape sequences, `stream` prints plain status lines instead of the block.

Use `--listen` to change the HTTP address, `--cache` to set the payload budget, `--cache-burst` to size the [cache burst](#configuration-and-lifecycle) or turn it `off`, `--peer` to add a direct `ip:port`, and `--print-url` to get a URL for scripts. `--no-dht` disables DHT discovery, `--no-upnp` and `--no-natpmp` disable UPnP and NAT-PMP/PCP port mapping, and `--no-lsd` disables local service discovery. Run `seedpipe stream --help` for the full option list.

## Daemon

Start the server in one terminal and use `add` and `ls` in another. `add` accepts the same inputs as `stream` and prints JSON containing the torrent's `info_hash`. To remove a torrent, pass that hash to `seedpipe rm`.

```bash
seedpipe serve
```

```bash
seedpipe add /path/to/file.torrent
seedpipe ls
curl --fail http://127.0.0.1:7373/healthz
```

The default address is `http://127.0.0.1:7373`. The daemon prints its bound addresses at startup. Set `SEEDPIPE_SERVER` or pass `--server` to point `add`, `ls` and `rm` at a different address. Stop the server with `seedpipe stop` (an authenticated `POST /api/v1/shutdown`; it waits until the daemon has exited), Ctrl-C, SIGTERM or SIGHUP (closing its terminal; under `nohup` it keeps running), or on Windows by closing its console window; each saves state and exits cleanly.

`add`, `edit` and `ls` print a summary on a terminal and JSON when their output is piped or redirected; `--json` or `--human` picks one. `files`, `resume` and `status` print text unless given `--json`. Sizes and rates use binary units (KiB, MiB, GiB) everywhere. Colour appears only on a terminal and never with `NO_COLOR` set; progress redraws in place on a terminal; otherwise only the line saying the buffer is full is printed (warnings still are).

`add` of a magnet waits while the daemon fetches its metadata from peers (it says so on stderr), up to the daemon's metadata timeout of about a minute. If the metadata has not arrived by then, it exits with status 75; the torrent is registered if the metadata arrives later, so check with `seedpipe ls` or add it again.

The control commands (`add`, `edit`, `ls`, `files`, `resume`, `rm`, `playback`, `status`) exit with:

| Status | Meaning |
|---|---|
| 0 | Success. |
| 1 | The request failed; the message says why (the daemon's own explanation for an HTTP error). |
| 2 | Invalid arguments. |
| 69 | The daemon could not be reached. The message gives the cause and, for a local address, says to start it with `seedpipe serve`. |
| 75 | A temporary failure worth retrying later: the daemon is busy (`429`, `503`), still fetching a magnet's metadata, or gave up on it (`504`), or the request timed out. |

`add --temporary` adds a torrent to play without keeping it: the daemon never saves it or its resume positions, and removes it 5 minutes after its last use, or when it restarts. A player paused for about 10 minutes no longer counts as use. `ls` marks it `(temporary)`. Add it again without `--temporary` to keep it. A torrent already in the library stays there, and the command says so.

Attach display information and a category when adding a magnet or `.torrent` file. Categories are `movie`, `series`, `music`, `other` and `none` (the default). Seedpipe retains these fields across restarts when daemon state is enabled.

```bash
seedpipe add /path/to/file.torrent --category movie --title "Display title" --original-title "Original title" \
  --poster-url https://example.org/poster.jpg --description-url https://example.org/film
```

The [control API](openapi.yaml) accepts the same optional fields in JSON or multipart requests. Re-adding a registered torrent keeps its existing fields. The CLI and web console list total torrent size and connected seeders. Search by title, original title, torrent name or info hash (case, accents and separators are ignored, and every word must match), and combine search with a category filter. For example, run `seedpipe ls --category movie --search "Display title"`.

Use **Edit details** on an existing torrent or run `seedpipe edit INFO_HASH --category series --title "Updated title"`. The edit command accepts the same display fields as `add`. Omitted flags keep their values. Pass an empty string to clear a title or URL, or use `--category none` to clear the category.

`seedpipe files INFO_HASH` lists a registered torrent's files with the index that `playback --file` takes, the size, the resume mark and the path. The mark is the time a player stopped at (`~1:09:12` when estimated from the byte offset, see below), how far by bytes the last stream got, `watched` once the file was watched to the end (it stays watched when you go back to an earlier scene; `watched 12:34` while you watch it again), or `-`. It asks the daemon, so unlike `info` it needs no metadata from the swarm. Add `--json` for the API's file list.

`seedpipe resume` lists **Continue watching**: files that stopped part-way, newest first (`--limit`, default 20, at most 100; `--json` for the API's list). Files watched to the end (95% of a reported time or its last minute, under 10 minutes its last tenth, or 97% of the bytes; they stay watched until forgotten or marked unwatched) and files with under 1% read and no reported time are left out. `seedpipe resume clear INFO_HASH FILE` forgets one file's mark, and that it was watched; give `--server` and `--token` after `clear`.

When a player reports no position (VLC), the resume time is estimated: the byte offset scaled by the duration read from the file's container header (MKV/WebM or MP4/MOV, read once from bytes already in memory). Estimates show with `~` and resume 10 seconds early, since the byte offset runs ahead of the picture by the player's buffer.

#### API only, console, LAN control

`seedpipe serve` serves the REST API, playback and `/metrics`; the web console only with `--web-ui`. `--no-web-ui` turns it off even when the config file sets `web_ui`, which leaves the API alone. Management over plain HTTP is loopback-only by default. `--lan-control` (or `SEEDPIPE_LAN_CONTROL=1`, or `"lan_control": true`) also accepts it from other devices with the token, for a trusted LAN without HTTPS; it refuses to start without a token, and to be reachable the listener must be on a LAN address, such as `--listen 0.0.0.0:7373`. `--no-lan-control` (or `SEEDPIPE_LAN_CONTROL=0`, `--lan-control=false`) turns it off whatever the config says. The token travels in cleartext, so prefer HTTPS where you can. At startup the daemon prints which surfaces are on to stderr and, when it listens on all interfaces (`0.0.0.0` or `[::]`), the URL other devices use, such as `http://192.168.1.50:7373` (and its `/ui` with LAN control; without it the console answers this machine only). `seedpipe doctor` checks this machine (whether serve's HTTP and BitTorrent ports are free, the state directory is writable and has space, the open-file limit allows the peer target, the cache fits in memory, and which of DHT, UPnP, NAT-PMP/PCP and LSD it would start with) and the daemon the client commands reach (whether it answers, accepts the token, runs the same version, saves its state, listens on its BitTorrent port and has disk space for its state); it exits 1 when a check fails, and `--json` prints the checks. `seedpipe doctor` and `seedpipe config show` also report any size, port, peer target, timeout or rate limit, from the environment or the config file, that `serve` would refuse.

```bash
SEEDPIPE_TOKEN=secret seedpipe serve --listen 0.0.0.0:7373 --lan-control --no-web-ui
```

The control commands refuse to send a token over plain HTTP to another device. On a trusted network, pass `--allow-http` (or `SEEDPIPE_ALLOW_HTTP=1`):

```bash
seedpipe ls --server http://192.168.1.50:7373 --token XXXX-XXXX --allow-http
```

### Live status

Use `status` to inspect the running daemon. Pass a torrent (hash, prefix or title) for torrent and stream details. `--watch` refreshes once per second, redrawing in place on a terminal and printing one snapshot after another otherwise. Combine it with `--json` to capture one JSON snapshot per line. `status` accepts the same `--server` and token settings as `ls`. Each stream shows its health (`ok`, `marginal` or `too slow`), the media rate it needs and the seconds of media buffered ahead; the daemon summary counts `slow` streams and, when the [update check](#update-check) has found a newer release, ends with a line such as `update seedpipe 0.5.0 is available` and the release's page.

Watch mode honors `Retry-After` and backs off on transient connection errors. Authentication and other permanent request errors stop the command. `status INFO_HASH --debug` prints the scheduler's stall report (plain text, unstable format) for a loaded torrent.

```bash
seedpipe status
seedpipe status "$INFO_HASH" --watch
seedpipe status "$INFO_HASH" --watch --json
seedpipe status "$INFO_HASH" --debug
```

### Web console

The console supports English, Russian, Ukrainian, Belarusian, French and Simplified Chinese. It follows your browser’s language by default and falls back to English. Choose **Language** on the sign-in page or in the console header to override it. The browser remembers your choice for a year.

Run `seedpipe serve --web-ui` and open [http://127.0.0.1:7373/ui](http://127.0.0.1:7373/ui). The console can add and remove torrents, copy file and M3U playlist links, and show live server-side playback statistics. Sort the library by newest, name or size; search ignores case, accents of Latin letters and separators. **Remove all**, below the list, removes every torrent shown at once, after asking: the whole library, or with a category or a search only the matches. Each torrent has its own page (its title on the card) with stream and subtitle links, and MP4, WebM, Ogg and common audio files play in the browser (Ogg not in every Safari) with their subtitles (**Watch in browser**). The [optional desktop HLS worker](#browser-player-and-desktop-hls) adds browser playback for some MKVs. The stream link opens the original file in an app such as VLC. Sign in with the management token if one is configured. With an HTTPS listener (`--https-listen`) the console is there too, at `https://<address>:<port>/ui`; with a token it also answers other devices there, without `--lan-control`, by IP address or by a name its certificate (`--tls-cert`) covers. Links copied from it for other players use the plain-HTTP listener when that listens on the network (players often refuse a self-signed certificate), else that `https://` address, unless Settings names another playback address. Each console keeps its own sign-in. A sign-in lasts an hour and is renewed while you use the console, or while the library page stays open; with daemon state enabled it also survives restarts, until the token changes. When it ends, the console returns to the sign-in page. Each device gets about one sign-in attempt per second, so one mistyping or guessing does not lock out the others. If live updates stop (for example, more than 16 pages are open), the library page says so and offers to reload.

The console is available over loopback HTTP, and to other devices on the LAN with `--lan-control` (addressed by IP; see [Remote access](#remote-access) for Tailscale, SSH and reverse proxies). If the player connects through a different address, set `--web-ui-playback-origin` to the HTTP(S) origin it can reach. Signed links work through either listener. Under **Settings**, change the playback origin or the default four-hour lifetime for newly generated console links. Changes take effect immediately and survive restarts when daemon state is enabled. Leave the origin blank to use the launch setting or the browser address.

**Pair a phone.** With a token and `--lan-control` on a LAN address, `serve --web-ui` prints a QR code at startup (on a terminal only, never into a service log) with the console's LAN address and a one-time pairing code, such as `XXXX-XXXX`. Scan it and the phone is signed in without typing the token; or open the console and type the code under **Or a pairing code**. A code works once and for five minutes, and a new one replaces it: `seedpipe pair` asks a running daemon for another (pass `--console-url http://ADDRESS:PORT` when the phone reaches it by another address, such as a Tailscale IP). The code travels in the address's `#` fragment, which the browser never sends, so no server or proxy log records it. The browser then stays signed in until it has not used the console for 90 days, you sign out, or the token changes; at another address (say, after the daemon's IP changes) it signs in again. Each device may try one code per second, and five wrong codes in total burn the live one; then issue a new code.

```bash
SEEDPIPE_TOKEN=$(openssl rand -hex 16) seedpipe serve --web-ui --lan-control --listen 0.0.0.0:7373
seedpipe pair            # another code for a running daemon
```

**Allow an app.** An app such as [Lampa](lampa.md) can ask for the token instead of having you type it. The library page then shows its name, address and a two-digit number, with **Allow** and **Don't allow**; allow it only if the app shows the same number. From a terminal, `seedpipe access` lists the requests, `seedpipe access 42` allows the one with that number and `seedpipe access 42 --deny` refuses it. A request waits five minutes. An app on another device needs `--lan-control`, and a web page `--cors-origin`.

Under **Settings > Network & cache**, edit the memory cache, the cache burst, peers per torrent, BitTorrent port, DHT, public trackers, UPnP, NAT-PMP/PCP, stall timeout, the rate limits and **Check for updates**; each field shows its default and the value the engine runs with now. The values are saved with daemon state and apply at the next engine start, except those marked **Applies at once**: the rate limits and **Check for updates** (see [Configuration and lifecycle](#configuration-and-lifecycle)). **Save and restart** restarts the engine in place, in `seedpipe serve` as in the TV app: playback pauses for a few seconds while the addresses, the library and sign-ins stay. A field fixed by a launch option shows a **Set at launch** badge. When the BitTorrent port could not be bound, the page says so and why, and shows the free port seedpipe listens on instead; only when no port could be bound does the running value read `not listening` (see [outbound-only mode](#outbound-only-mode)). **API reference** opens the [API docs page](http-api.md) (`/api/docs`), where you can also try each call.

The library shows unfinished files in **Continue watching**, newest first. Select a torrent cover or a **Continue watching** entry to open its file list. Then choose a file and its playback action. A file that stopped part-way shows `Stopped at 30:04 of 45:12` when the player reported a time, `Stopped at ~30:04` when estimated from the byte offset and the container's duration, or `Watched to about 40%` when no duration is known (hidden under 1%). A file watched to the end shows `Watched`, without Resume; it stays watched when a later stream goes back, until you forget it. A video with sidecar subtitles (`Movie.en.srt`, `Subs/English.srt`) lists them as links under its name: WebVTT for SRT and WebVTT files, ASS/SSA as they are. **Resume** issues a playback link that starts there (a `#t=` fragment in seconds, which browsers and several players honor), **Start over** one from the beginning, or the forget button to clear the mark. A single-file torrent shows its progress on its card. Open the file list from a torrent cover or **Files** in the card's ⋯ menu. Every file's playback dialog leads back to the list. A card's link button copies a fresh stream link (a playlist link for a multi-file torrent); where the browser cannot copy, as on a plain-HTTP LAN address, it opens the playback dialog instead, which on phones also offers **Share…** and **Open in VLC**. **Now streaming** lists open streams and buffering sessions: select a file name to reopen its playback dialog, **Copy link** to copy it again, or **Stop** to end a buffering session. When a stream has found no peers for 15 seconds, the panel and the dialog say so. **Debug report** in the card's ⋯ menu downloads the scheduler's stall report for a loaded torrent (the text of `GET /api/v1/torrents/{ih}/debug`), to attach to a bug report. Console icons are [Lucide](https://lucide.dev) (ISC license, see `crates/httpd/src/web_ui/assets/LUCIDE-LICENSE.txt`).

A torrent added from [Lampa](lampa.md) with **Keep torrents in Seedpipe** off is temporary: its card and page say **Temporary · removed when idle**. It is not saved in the library, saves no positions, and is removed 5 minutes after nothing plays from it. **Keep** (in the card's ⋯ menu, and on its page) saves it as an ordinary torrent, as an add of its magnet link through `POST /api/v1/torrents` without `"temporary"` does; the marker then goes. The TV app shows the same marker and **Keep**.

The default binary includes the console assets and the API docs page. Use `cargo build --release -p seedpipe --no-default-features --features persist` to build the daemon with persistence and omit both (add `api-docs` to keep the docs page without the console). To rebuild the bundled stylesheet after editing the UI, run `npm ci && npm run build` in `crates/httpd/src/web_ui/assets`.

#### Browser player and desktop HLS

**Watch in browser** uses the same controls for direct media and HLS. The
timeline displays movie time and buffered ranges. Double-tap or double-click
the left or right third of the video to skip ten seconds in that direction.
Focus the player to use
Space or K for play and pause, arrow keys for five-second seeks, J and L for
ten-second seeks, F for fullscreen, M for mute, and C for subtitles. Browser
resume positions are saved when daemon state is enabled.

**Play all**, on the torrent's page and at the top of its file list when
the browser can play two of its files or more, plays them one after
another in episode order (E2 before E10). It starts where you left off:
the file that stopped part-way most recently, else the one after the
last episode you watched (in episode order, so rewatching an early one
does not move it back), else the first episode, or the film. Files named
as samples or extras do not count. When a file ends, the player says the
next one starts in 5 seconds, with **Cancel**; the page also links the
next file (**Next:**), and the player's next button or Shift+N goes on at
once. A watched file plays from the start, one stopped part-way from
there.

Install the [GStreamer companion](../packaging/hls/README.md) and start
`seedpipe serve --web-ui --web-hls` to watch supported MKVs. The desktop
daemon passes H.264 and HEVC video through and converts supported audio
when necessary. Use the Audio menu to switch tracks, which restarts the
stream at the current movie position. The Subtitles menu lists sidecar
files and the MKV's supported embedded text tracks. ASS styling and image
subtitles require an external player. HEVC playback depends on the
browser and system decoder. Up to two HLS sessions can run at once.
Leaving the page or staying paused for ten seconds releases the session.
Web apps can use the same conversion through the API, with or without
`--web-ui`; see [Desktop HLS](http-api.md#desktop-hls).

### Configuration and lifecycle

`serve --config PATH` or `SEEDPIPE_CONFIG` loads a JSON file; without either, `config.json` in the per-user config directory is read when it exists (`~/.config/seedpipe` or `$XDG_CONFIG_HOME/seedpipe` on Linux, `~/Library/Application Support/seedpipe` on macOS, `%APPDATA%\seedpipe` on Windows). For settings with multiple sources, flags take precedence over environment variables, then JSON, then profile defaults. For instance, this config uses a separate loopback port, switches to the TV profile and disables UPnP.

```json
{
  "listen": "127.0.0.1:7373",
  "profile": "tv",
  "no_upnp": true,
  "client": { "player": "mpv" }
}
```

The client commands (`ls`, `play`, `status` and the rest) read the same file (`--config` or `SEEDPIPE_CONFIG` for them too). Its `client` section may set `server`, `token`, `allow_http` and `player` (the default for `play --exec`). Without `client.server` they use the file's `listen` address over loopback, and, for that loopback server only, its `token`; options and environment variables still win. When `client.server` is set, `client.token` and `client.allow_http` go only to that server: a different `--server` gets neither. When it is not set, they go to whatever server a command addresses, including one given with `--server`, so with `allow_http` on a token in the file can cross the network in cleartext; set `client.server` to bind them to one server. Every client command takes `--server` (or `--url`), `--token` and `-q/--quiet`, which keeps notices and progress off stderr. `seedpipe config show` prints the effective client settings and what `serve` would take from the environment, the file and the defaults, each with its source (tokens are never printed); `seedpipe config show --remote` prints a running daemon's engine settings, running, saved and default.

| Setting | Flag | Environment variable | JSON key |
|---|---|---|---|
| HTTP address | `--listen` | `SEEDPIPE_LISTEN` | `listen` |
| Daemon state directory | `--state-dir` | `SEEDPIPE_STATE_DIR` | `state_dir` |
| Disable daemon state | `--no-state` | — | `no_state` |
| Additional HTTPS address | `--https-listen` | `SEEDPIPE_HTTPS_LISTEN` | `https_listen` |
| TLS certificate chain and private key (PEM) | `--tls-cert`, `--tls-key` | `SEEDPIPE_TLS_CERT`, `SEEDPIPE_TLS_KEY` | `tls_cert`, `tls_key` |
| Self-signed certificate for the HTTPS address instead | `--tls-self-signed` | — | `tls_self_signed` |
| Profile | `--profile` | `SEEDPIPE_PROFILE` | `profile` |
| Payload cache size, such as `32MiB` | `--cache` | `SEEDPIPE_CACHE` | `cache` |
| Cache burst while a stream downloads flat out, such as `256MiB`, or `off` | `--cache-burst` | `SEEDPIPE_CACHE_BURST` | `cache_burst` |
| Peer target | `--peer-target` (was `--peers`) | `SEEDPIPE_PEERS` | `peers` |
| BitTorrent port (`0` picks a port automatically and, with daemon state, keeps it) | `--bt-port` | `SEEDPIPE_BT_PORT` | `bt_port` |
| Shared token | `--token` | `SEEDPIPE_TOKEN` | `token` |
| Enable or disable the web console | `--web-ui`, `--no-web-ui` | — | `web_ui` |
| Accept management from the LAN over plain HTTP (needs a token) | `--lan-control`, `--no-lan-control` | `SEEDPIPE_LAN_CONTROL` | `lan_control` |
| Fetch `.torrent` links from loopback, LAN and other non-public addresses, such as a local Jackett or Prowlarr (off: public addresses only; see below) | `--fetch-private` | — | `fetch_private` |
| Also play without a token for requests to this host name (repeatable; see [TLS and token auth](#tls-and-token-auth)) | `--allow-host` | — | `allow_hosts` (a list) |
| Let web pages on this origin call the API and read media (repeatable; `*` needs a token; see [HTTP API](http-api.md)) | `--cors-origin` | — | `cors_origins` (a list) |
| Origin for absolute links in playlists and play responses, behind a reverse proxy or NAT (see [Remote access](#remote-access)) | `--public-origin` | — | `public_origin` |
| Believe a reverse proxy's `X-Forwarded-*` and `Forwarded` headers | `--trust-proxy` | — | `trust_proxy` |
| Advertise the HTTP listener with multicast DNS (a build with the `mdns` feature, Unix only) | `--mdns` | — | `mdns` |
| DLNA media server for smart TVs (see [DLNA for smart TVs](#dlna-for-smart-tvs)) | `--dlna` | — | `dlna` |
| Playback origin for the web console | `--web-ui-playback-origin` | — | `web_ui_playback_origin` |
| Disable DHT, the built-in [public trackers](#public-trackers), UPnP, NAT-PMP/PCP or local service discovery (`--dht`, `--upnp` override the file) | `--no-dht`, `--no-public-trackers`, `--no-upnp`, `--no-natpmp`, `--no-lsd` | — | `no_dht`, `no_public_trackers`, `no_upnp`, `no_natpmp`, `no_lsd` |
| Peer, tracker and DHT traffic only through a SOCKS5 proxy, a network interface or a local address (one of them; a build with the `proxy` feature, see [Egress control](#egress-control)) | `--proxy`, `--bind-interface`, `--bind-address` | `SEEDPIPE_PROXY`, `SEEDPIPE_BIND_INTERFACE`, `SEEDPIPE_BIND_ADDRESS` | `proxy`, `bind_interface`, `bind_address` |
| Terminal read stall timeout: a stream fails after this long without data for the part it waits on (seconds, default `30`, minimum `11`) | `--stall-timeout` | `SEEDPIPE_STALL_TIMEOUT` | `stall_timeout` |
| A stream fails after waiting this long on one piece even while its data still trickles in (seconds, default `300`, minimum `11`; never less than the stall timeout) | `--stall-hard-limit` | `SEEDPIPE_STALL_HARD_LIMIT` | `stall_hard_limit` |
| With daemon state, unload a torrent asleep this long with no stream open back to its saved record (minutes, default `30`, `0` never) | `--idle-unload` | `SEEDPIPE_IDLE_UNLOAD` | `idle_unload` |
| IP blocklist file: P2P (PeerGuardian) or eMule DAT ranges, CIDR blocks or single addresses, one per line (unpacked); builds with the `blocklist` feature | `--blocklist` | `SEEDPIPE_BLOCKLIST` | `blocklist` |
| Peer protocol encryption (MSE/PE): `off`, `prefer` (default) or `require`; builds with the `mse` feature, which is on by default | `--encryption` | `SEEDPIPE_ENCRYPTION` | `encryption` |
| Download and upload limits over all torrents (KiB/s; `0`, the default, is none; at least `16` when set) | `--download-limit`, `--upload-limit` | `SEEDPIPE_DOWNLOAD_LIMIT`, `SEEDPIPE_UPLOAD_LIMIT` | `download_limit`, `upload_limit` |
| Keep a paused torrent warm (seconds, default `300`; `0` turns it off) | `--keep-warm` | `SEEDPIPE_KEEP_WARM` | `keep_warm` |
| Let the computer idle-sleep while streaming (see below) | `--no-keep-awake` | — | `no_keep_awake` |
| Do not ask GitHub once a day for a newer release (see [Update check](#update-check); `--update-check` overrides the file) | `--no-update-check` | — | `no_update_check` |

While a stream is reading (a player or a prebuffer, not a paused stream), `serve` keeps macOS (a `PreventUserIdleSystemSleep` power assertion, visible in `pmset -g assertions`) and Windows (an idle-timer reset every 20 seconds) from idle-sleeping; the display may still sleep. It checks every 20 seconds and lets go once streaming stops. Linux has no such hook in `seedpipe`: start the daemon under `systemd-inhibit --what=idle:sleep seedpipe serve` to keep the machine awake while it runs. `stream` does not do this; the player it starts usually does.

A `.torrent` link the daemon fetches itself (the `link` of an API add or play, as Lampa and other web apps send) may lead only to public addresses, on every redirect too: a link to loopback, the LAN, a link-local address or another non-public address fails with `502` `torrent-fetch-failed`, so a client cannot use the daemon to reach this machine's or the LAN's own services. Start `serve --fetch-private` (or set `"fetch_private": true`) when your indexer, such as Jackett or Prowlarr, runs on this machine or the LAN. The CLI fetches a URL given to `add`, `play`, `stream` or `info` itself (`add` and `play` then send the daemon the file), so this limit does not apply there. The TV app has no such setting and fetches from public addresses only.

| Profile | Payload cache | Cache burst | Peer target | Concurrent dials per torrent | UPnP |
|---|---:|---:|---:|---:|---|
| `desktop` (default) | 64 MiB | 256 MiB | 80 | 32 | on |
| `tv` | 32 MiB | 128 MiB | 40 | 16 | on |

While a torrent has few peers, attempts that get no answer within half a second stop counting, so up to twice the listed dials can be open. The TV profile uses one hashing thread. UPnP searches the LAN once, then maps TCP and uTP (UDP) on the BitTorrent port over HTTP, renewing the hour-long lease every 30 minutes; routers list the mappings as `seedpipe/v` and the version (for instance `seedpipe/v0.1.0`), and seedpipe removes them when it stops. NAT-PMP/PCP, also on in both profiles, maps TCP and uTP with one small message each per hour on routers that support it (many home routers, including those running miniupnpd, answer both). The peer limit also depends on the process's file-descriptor limit. Run `seedpipe doctor --profile tv` on the target device to check its limits against the tv defaults and see which discovery and port mapping it would use. The cache budget covers torrent payload. Process memory includes other allocations, and the engine can raise the payload budget to fit four pieces for torrents with unusually large pieces, up to 256 MiB or the cache size if larger; a torrent needing more is refused, and the budget drops back when such a torrent is removed.

The **cache burst** lets the payload budget grow above the cache while a stream downloads as fast as its peers send: more seconds of read-ahead let slower peers finish their pieces in time, which in the simulator's slow-swarm scenarios reads about a quarter more. It also grows for a player reading at its own pace while the peers send clearly faster than it plays, until about 20 seconds of video are cached ahead (on the TV's 32 MiB a 20 Mbit/s video otherwise gets about 8), and keeps that while the player reads it, even when the swarm stalls. It grows in steps toward the burst size (a total, not an addition; `--cache-burst`, `SEEDPIPE_CACHE_BURST`, `cache_burst`), and goes back to the cache about 10 seconds after no stream downloads flat out or needs it to read ahead, by dropping pieces already read; one burst is shared by all torrents. `serve` and `stream` let it use only half of the memory the system has free beyond 1 GiB, read every 5 seconds (on Linux within the memory limit of a container or a systemd unit too), and shrink it at once when that falls; with under 2 GiB of RAM, or where the memory cannot be read, it stays off. The TV app decides from Android's memory state instead (see [Android TV](android-tv.md#settings)). `off`, or a size not above the cache, turns it off. `seedpipe status` shows an active burst, and `GET /api/v1/status` reports it as `cache.burst`.

With daemon state enabled, the web console, `PUT` or `PATCH /api/v1/settings` and the TV app can save engine settings on top of the launch configuration: cache (16 to 4096 MiB; 512 MiB on 32-bit builds such as armeabi-v7a TV boxes; the TV app also clamps a saved cache to a quarter of the device's RAM at start), cache burst (0 for off, or the same range), peer target (1 to 500), BitTorrent port, DHT, public trackers, UPnP, NAT-PMP/PCP, stall timeout (11 to 600 seconds) and the [update check](#update-check). The download and upload limits are saved from the web console, the API and the TV app's Settings screen. A setting given by a flag, environment variable or JSON key is locked: the saved value for it is dropped on save and launch options win. Saved settings apply at the next engine start, except the rate limits and the update check, which apply as soon as they are saved. The peer target is still capped by the file-descriptor limit. Launch options take wider ranges than saved settings (a cache under 16 MiB, for example), but the peer target must be at least 1.

Two cargo features add privacy modules: `mse`, on by default, and `blocklist`, off by default (`cargo build --release -p seedpipe --features blocklist`).

With `--encryption prefer`, the default, seedpipe opens each outbound connection with an MSE/PE exchange (768-bit Diffie-Hellman, then RC4 both ways) and redials in plaintext when the peer does not answer it; inbound it accepts both. `require` refuses plaintext peers both ways, which also means fewer peers. Magnet metadata fetches follow the same policy. Encryption hides the protocol from traffic shaping; it does not authenticate peers or hide what is downloaded from them. A peer that does not speak MSE costs `prefer` one extra connection attempt the first time; after that seedpipe remembers it and connects in plaintext straight away, until an attempt fails. Only a peer that hangs up on MSE or answers without it is remembered so: one that lets the exchange time out is asked again each time, since a slow link looks the same.

The blocklist is read when a torrent first needs peers or a peer first connects, never at start, so it costs no memory until then (about 8 bytes per merged IPv4 range after that; a 250,000-line list takes about 2 MiB). It then applies to every peer address: discovered, remembered, configured with `--peer`, offered over PEX and connecting in. DAT ranges with an access level above 127 are allowed. Restart to read a changed list.

The rate limits are engine-wide token buckets for piece payload (`stream` and `info` take the same flags). A download waits before its payload is read from the socket, so TCP slows the sender; that wait does not count against the peer's 30-second message deadline. Other blocks wait in turn and take their share only when they pass. Blocks the scheduler requests for a stream's critical range (the bytes right after the player's position) skip that queue and do not wait: they may run up to one second of the limit ahead and later blocks repay it, so a stream that is about to stall is served first and the average still holds to the limit. While the upload limit holds a block back, the peer's other messages (our requests, cancels, choke and have) still go out. Only when those blocks alone exceed the limit do they wait too. A critical block can still queue behind an ordinary block that the same peer sent before it.

#### Public trackers

Every torrent that is not private is also announced to a built-in list of 24 public trackers, besides the ones its link or `.torrent` file names, because many links carry dead trackers or none. They receive what any tracker does: the info hash, your IP address and port, and how much you transferred. A magnet link does not say whether its torrent is private; until its metadata has arrived, the DHT and the public trackers are asked as for any other, and a private torrent is then taken off the public trackers and uses its own only. `--no-public-trackers`, or **Public trackers** in the console or the TV app's settings, turns the list off, and so does turning DHT off. The list is part of the build: seedpipe downloads none, and the trackers it adds do not appear in the magnet links it shows.

#### Outbound-only mode

The BitTorrent listener takes IPv6 and IPv4 peers on one port. The automatic port (`0`, the default) picks a free port; with daemon state, the next start reuses it while it stays free, so a router forward keeps working. If the configured port cannot be bound when the engine starts (another program holds it, or it is a privileged port), seedpipe logs a warning and listens on a free port instead until the next restart: peers can still connect in, but a router forward or firewall rule for the configured port does not reach it. The web console and the TV app's Settings say so, and `bt_port_error` gives the reason while the running port is the free one.

Only when no port can be bound at all (say, a listen address that is not on this host) does seedpipe run without a peer listener:

- no peer can connect to seedpipe, over TCP or uTP, and UPnP maps nothing;
- seedpipe still dials peers itself, over TCP only;
- trackers are still announced to, with port 0, and return peers;
- the DHT, when enabled, still finds peers but announces no port;
- manual (`--peer`) and known peers are dialed as usual.

Fewer peers can be reached this way, so playback may start slower. `GET /api/v1/settings` and `GET /api/v1/status` give the reason as `bt_port_error` with a running port of `0`, `seedpipe_bt_listening` is `0`, the web console's Settings show it in a notice above the engine fields, and the TV app's Settings show it under the BitTorrent port row. Pick a free port, or `0` for an automatic one, and restart.

#### Egress control

A build with the `proxy` cargo feature (off by default: `cargo build --release -p seedpipe --features proxy`) can keep BitTorrent traffic on one path. Each option is a kill switch: when the path is unavailable, nothing connects rather than connecting another way.

- `--proxy socks5://[user:password@]host[:port]` (port 1080 by default) dials peers and HTTP(S) trackers through a SOCKS5 proxy, which also resolves tracker host names. A SOCKS5 proxy carries TCP only here, so there is no peer listener (no inbound peers), no uTP, no UDP trackers and no DHT.
- `--bind-interface NAME`, such as a VPN's `tun0`, binds the peer listener, uTP, peer dials, trackers and the DHT to that interface (Linux, Android and macOS; on Linux and Android kernels before 5.7 it needs `CAP_NET_RAW`, which an unrooted Android app never has, so there every bind fails). While the interface is missing, seedpipe does not listen and every dial fails; dials and HTTP trackers work again once it returns, the listener, UDP trackers and the DHT after a restart.
- `--bind-address IP` binds the same sockets to one local address; peers of the other IP family are not dialed. UDP trackers cannot be bound to an address, so they are asked only when it is the only routable address of its interface (and never on Windows); otherwise only HTTP(S) trackers are.

With any of them, LSD and UPnP and NAT-PMP/PCP port mapping are off, since they talk to the LAN outside the chosen path. A `.torrent` link the server fetches (an `http(s)` `link` to add or play) takes the chosen path as HTTP trackers do, or fails with `502` `torrent-fetch-failed`. Tracker and `.torrent` link host names are still resolved by the system resolver with an interface or address. A `.torrent` link may lead only to public addresses unless `serve --fetch-private` is given; through a SOCKS5 proxy, which resolves host names itself, only addresses written in the link (and `localhost`) can be refused, and the proxy's own network decides the rest. `GET /api/v1/status` reports the path as `network.egress` (without proxy credentials), and `serve` prints it at startup.

Once playback has started, closing the last active reader starts a three-second grace period. A paused reader is detected after 30 seconds without polling; while every reader is paused the torrent stays warm for five minutes (`--keep-warm`; `0` turns this off, so a paused torrent sleeps after the grace period) with its eight best peers and its cached pieces. Sleep closes peer connections and releases cached payload, while retaining metadata and known peers. It keeps only the verified pieces a paused reader needs next: its critical piece (about 1 MiB from its position) and the 2 MiB just behind it. A critical piece that is still partly downloaded at sleep is dropped and fetched again on resume. The next request for file data wakes the torrent. A metadata-only `HEAD` leaves it asleep. With the one-shot `stream` command, use `--sleep-after` to change the grace period and `--keep-warm` the warm phase.

By default, `serve` stores torrent metadata, resume positions, saved engine settings and known peers in `seedpipe.redb` in the per-user state directory (`~/.local/state/seedpipe` or `$XDG_STATE_HOME/seedpipe` on Linux, `~/Library/Application Support/seedpipe` on macOS, `%LOCALAPPDATA%\seedpipe` on Windows; `seedpipe config show` prints it as `state_dir`). Android requires an explicit `--state-dir`. Restored torrents are listed immediately and load their piece hashes on first use.

Known peers let a restarted daemon skip most of the ramp-up. Peers that stay connected for at least 10 seconds are remembered per torrent (up to 50, most recent first) and saved every 60 seconds, on sleep and on stop. The next start dials them first, before trackers and the DHT answer, the way each answered last time (with or without encryption, over TCP or uTP). Peers that fail to connect or get banned are dropped, and removing the torrent clears its list.

#### Update check

`serve`, like the engine in the TV app, asks GitHub which seedpipe release is the latest: 3 minutes after start, then once a day; after a failure it tries again in an hour, then waits twice as long each time, up to a day. The request is `GET https://api.github.com/repos/lieranderl/seedpipe/releases/latest` with a User-Agent of `seedpipe/` and the version, and it leaves through `--proxy` or `--bind-*` like tracker traffic (see [Egress control](#egress-control)). GitHub's answer skips drafts and prereleases, so release candidates are never offered. Only the version number is read, and the link shown is built from it; nothing is downloaded or installed. When the latest release is newer than the daemon, the web console shows a notice on the library page (dismissed per version) and a row under **Settings > About**, `GET /api/v1/status` reports it as `update`, `seedpipe status` prints a line, and the TV app posts a notification.

The check is on by default. `--no-update-check`, or `"no_update_check": true` in the config file (`--update-check` overrides the file), turns it off and locks it; otherwise **Check for updates** under **Settings > Network & cache**, `PUT /api/v1/settings` with `"update_check": false`, or **Settings > About > Check automatically** in the TV app turn it off at once. The one-shot `stream` command never checks. If you run a Docker image pinned to a version tag and upgrade on your own schedule, you may want it off.

### Run as a service

`seedpipe service install` runs `serve` in the background for your user: a systemd user unit on Linux (`~/.config/systemd/user/seedpipe.service`, logs in `journalctl --user -u seedpipe`) or a launchd agent on macOS (`~/Library/LaunchAgents/io.seedpipe.serve.plist`, logs in `~/Library/Logs/seedpipe/serve.log`). It writes the file, enables it at login and starts it; installing again replaces the file and restarts the service. Options after `--` go to `serve` and are checked first; relative paths in `--config`, `--state-dir`, `--tls-cert` and `--tls-key` are made absolute, since the service runs in another directory:

```bash
seedpipe service install -- --web-ui --listen 0.0.0.0:7373 --lan-control
seedpipe service status
seedpipe service uninstall
```

The service uses the same state directory as an interactive `serve`. It restarts after a crash but not after a clean exit, so `seedpipe stop` leaves it stopped until the next login or `seedpipe service install`. Keep the token off the command line, where the process list shows it (`install` refuses `--token`): on Linux put `SEEDPIPE_TOKEN=…` in `~/.config/seedpipe/seedpipe.env` (mode 0600), which the unit reads; on macOS put `"token"` in a [config file](#configuration-and-lifecycle), either the default `~/Library/Application Support/seedpipe/config.json`, which `serve` reads without being told, or another file passed with `-- --config ~/.config/seedpipe/serve.json`. A systemd user service runs only while you are logged in; `loginctl enable-linger` keeps it running without a session. `--print` prints the unit or property list instead of installing it. A Homebrew install points the service at `$(brew --prefix)/opt/seedpipe/bin/seedpipe`, not the versioned Cellar path, so it runs the new version after `brew upgrade` (restart it to switch).

The Homebrew formula also has its own service: `brew services start seedpipe` runs a plain `seedpipe serve` with no options: it uses the default config file if there is one, and otherwise listens on `127.0.0.1:7373` only. It logs to `$(brew --prefix)/var/log/seedpipe.log`. It restarts the daemon whenever it exits, `seedpipe stop` included, so stop it with `brew services stop seedpipe`. Use one of the two, not both: they would compete for the same port and state.

For a system-wide service on Linux, install the binary outside your home directory first (`install --system` warns when the binary or a path option is under `/home` or `/root`, which `ProtectHome=yes` hides), then print a system unit: it runs under a dynamic user with its state in `/var/lib/seedpipe`, reads `SEEDPIPE_TOKEN` from `/etc/seedpipe/seedpipe.env`, and is sandboxed (`ProtectSystem=strict`, `ProtectHome=yes`).

```bash
sudo install -m 755 seedpipe /usr/local/bin/
/usr/local/bin/seedpipe service install --print --system -- --listen 0.0.0.0:7373 --lan-control \
  | sudo tee /etc/systemd/system/seedpipe.service
sudo systemctl daemon-reload && sudo systemctl enable --now seedpipe
```

Windows has no built-in service support. [NSSM](https://nssm.cc) runs `serve` as a service; its stop sends Ctrl-C first, which `serve` handles as a clean shutdown. These steps are not exercised by CI:

```powershell
nssm install seedpipe C:\Tools\seedpipe.exe serve --listen 0.0.0.0:7373
nssm set seedpipe AppEnvironmentExtra SEEDPIPE_TOKEN=... SEEDPIPE_STATE_DIR=C:\ProgramData\seedpipe
nssm set seedpipe AppStdout C:\ProgramData\seedpipe\serve.log
nssm set seedpipe AppStderr C:\ProgramData\seedpipe\serve.log
nssm start seedpipe
```

The service then runs as LocalSystem, so set `SEEDPIPE_STATE_DIR` as above (its own `%LOCALAPPDATA%` is not yours), or use `nssm set seedpipe ObjectName` to run it as your account. NSSM restarts an application that exits, so stop the service with `nssm stop seedpipe`, or run `nssm set seedpipe AppExit 0 Exit` so that `seedpipe stop` keeps it stopped.

### Docker

Every release publishes a multi-architecture image (`linux/amd64`, `linux/arm64`, `linux/arm/v7`): the static Linux binary on a distroless base, about 15 MB, running as a non-root user with its state on the `/data` volume.

```bash
export SEEDPIPE_TOKEN="$(openssl rand -hex 16)"; echo "$SEEDPIPE_TOKEN"   # keep it: the console asks for it
docker run -d --name seedpipe --restart unless-stopped \
  -e SEEDPIPE_TOKEN -v seedpipe:/data \
  -p 7373:7373 -p 6881:6881 -p 6881:6881/udp \
  ghcr.io/lieranderl/seedpipe:latest serve --no-upnp --web-ui
```

With Docker Compose, copy [`packaging/docker/compose.yaml`](../packaging/docker/compose.yaml) into a directory, put `SEEDPIPE_TOKEN=...` in a `.env` file next to it and run `docker compose up -d`. Then open `http://<host>:7373/ui` and sign in with the token, or pair a phone from the console.

- **A token is required.** Requests from outside the container are network control, so the image turns on LAN control and the daemon refuses to start without `SEEDPIPE_TOKEN`. The token travels in cleartext over plain HTTP: keep the port on a network you trust, or put HTTPS in front (see [Remote access](#remote-access)).
- **Ports.** 7373 serves the API, playback links, the web console and `/metrics`; 6881 (TCP and UDP) is the BitTorrent port. UPnP is off, because a container's network is not your router's LAN: forward 6881 on the router for inbound peers, or run outbound only.
- **State.** The `/data` volume holds the library, resume marks and settings. Media is never written to disk; the piece cache is RAM (`SEEDPIPE_CACHE`, default 64 MiB, growing up to `SEEDPIPE_CACHE_BURST`, default 256 MiB, while a stream downloads flat out and the container's memory limit leaves room), so size any memory limit above it.
- **Options.** Every `serve` flag has an environment variable where `seedpipe serve --help` lists one (`SEEDPIPE_CACHE`, `SEEDPIPE_PEERS`, `SEEDPIPE_UPLOAD_LIMIT`, ...); others go after `serve` in the command. `--fetch-private` lets `.torrent` links reach a Jackett or Prowlarr on your LAN.
- **Upgrading.** `docker compose pull && docker compose up -d` (or pull and recreate the container); the volume carries over. Pin a version tag such as `:0.5.0` to upgrade on your own schedule, and add `--no-update-check` if the console should not say when a newer release is out.
- **Building it yourself.** `make image` builds a static musl binary for this machine's architecture with `cargo zigbuild` and tags `seedpipe:dev` (`IMAGE_ARCH=amd64|arm64|armv7` and `IMAGE=...` change that). It needs Docker, zig and cargo-zigbuild (`pip install cargo-zigbuild ziglang`), and cargo-about for the image's third-party notices (`cargo install --locked --features cli cargo-about@0.9.3`). A plain `docker build .` does not work: the [`Dockerfile`](../Dockerfile) compiles nothing and expects the context that `.github/scripts/oci-context.sh` lays out.

### TLS and token auth

Provide all three TLS options to add HTTPS. To serve HTTPS to other devices, bind the HTTPS address to the intended LAN interface and leave the plain HTTP listener on loopback. Use a certificate whose hostname the player or client can verify. The key may be RSA, ECDSA P-256 or P-384, or Ed25519; P-521 keys are not supported, and HTTPS trackers that present a P-521 chain cannot be verified.

```bash
seedpipe serve --https-listen 127.0.0.1:8443 \
  --tls-cert /path/to/cert.pem --tls-key /path/to/key.pem
```

Without a certificate, `--tls-self-signed` makes one: an ECDSA P-256 key and a certificate for `localhost`, loopback and the machine's LAN address, valid for 820 days. It is kept in the state directory (`self-signed-cert.pem`, and `self-signed-key.pem` readable by its owner only), reused at the next start, and replaced 30 days before it expires or when the LAN address it names has changed (which changes the fingerprint, so pinned clients pair again); delete both files to make a new one. With `--no-state` it is new at every start. No CA vouches for it, so browsers warn, and clients check it by its SHA-256 fingerprint instead, which `serve` prints at startup and the pairing QR code carries. `curl --cacert self-signed-cert.pem https://127.0.0.1:8443/healthz` trusts it for one command.

```bash
SEEDPIPE_TOKEN=$(openssl rand -hex 16) seedpipe serve --https-listen 0.0.0.0:8443 --tls-self-signed
```

Set `SEEDPIPE_TOKEN` in the daemon and control CLI environments to require a shared header token. HTTP clients can send `Authorization: Bearer <token>` or `X-Seedpipe-Token: <token>`. Management and metrics are available to loopback clients (where management is loopback-only and a token is set, `/metrics` also accepts it from the LAN in an `Authorization: Bearer` header; see the metrics notes under HTTP API). Other devices can use management routes over HTTPS when a token is configured, or over plain HTTP with `--lan-control`. A token in a query string is refused there. A wrong header token from another device uses up that client's attempt for one second, shared with the console sign-in, so further attempts get `429` with `Retry-After: 1`; clients that already gave the right token keep their own limit even while many other addresses fail. Clients behind one NAT address or IPv6 /64 share a limit. Loopback clients such as the CLI are not limited, except a web page on this machine that sends a token cross-site (as `--cors-origin` lets web apps do): its wrong guesses wait the same second, counted per page origin. `/healthz` remains accessible without a token. Without a token, management requests must be addressed to `localhost` or an IP address (so a DNS-rebinding web page cannot reach them), and requests that change state are refused when a browser marks them as cross-site (`Origin` or `Sec-Fetch-Site`). Tokenless playback (`/stream`, `/playlist`) has the same guard but also answers local names (a single label, or one ending in `.local`, `.lan`, `.home.arpa` or `.internal`); it also answers names given with `--allow-host NAME` (repeatable, or `"allow_hosts"` in the config file), such as a reverse proxy's or a dynamic DNS name, the host of `--public-origin`, and the host of the console's playback origin (`--web-ui-playback-origin` or the one saved in its settings). With a token, `serve` warns at startup when the token has fewer than 8 characters (not counting dashes and spaces) and other devices or web pages use it (HTTPS, `--lan-control` or `--cors-origin '*'`), and on a terminal suggests a random one (never into a service's log). A random `XXXX-XXXX`, like the TV app's token and pairing codes, is enough there: with one guess per second per device it would take centuries to find. It must be random, though: `ABCD-1234` is long enough to pass the check but easy to guess.

Stream and playlist responses carry `X-Content-Type-Options: nosniff` and `Content-Security-Policy: sandbox`, so a browser never runs one as a page. Each listener takes at most 256 connections, 32 of them from one non-loopback client (an IPv6 client by its /64); a connection over either limit is answered `503` with `Retry-After: 1` at once.

Use `playback` for a player that can only open URLs. It prints a signed read-only link for a file or playlist when token auth is enabled. The default lifetime is four hours, configurable with `--ttl` up to 43,200 seconds. Players re-check the link on every seek, so choose a lifetime that covers the whole viewing session. Signed links survive restarts when the daemon keeps its state and uses the same token. With `--no-state`, restarting invalidates signed links. One-shot `stream` issues its own playback URL with a four-hour default, adjustable with `--ttl` (the old `--playback-ttl` still works).

Find the `--file` index with `seedpipe files "$INFO_HASH"`.

```bash
seedpipe playback "$INFO_HASH" --file 0
seedpipe playback "$INFO_HASH" --base-url https://seedpipe.example:8443
```

`--prebuffer auto|SECS` (with `--file`; off by default) asks the daemon to buffer first, Auto or that many seconds of media, shows progress on stderr, and prints the URL once the buffer is full. Ctrl-C cancels the session and prints nothing.

```bash
mpv "$(seedpipe playback "$INFO_HASH" --file 0 --prebuffer 10)"
```

`seedpipe play TORRENT [FILE]` does it in one step. Wherever a command takes a torrent, give its info hash (hex or base32, either case), a unique prefix of at least four hex digits, or part of its title or name; an ambiguous match lists the candidates. `rm`, `edit` and `resume clear` take no part of a name: only the hash, a prefix of it, or the whole name or title, so a mistyped prefix cannot pick some other torrent. `play` also takes a magnet, a `.torrent` file or URL, or `-`, and adds it first; with `--temporary` it is not kept, as with `add --temporary`, and an info hash is a source to add too. A player started with `--exec` holds such a torrent until it exits, even paused; a command that exits at once, such as `open`, does not. The file is an index or a unique part of its name. Without one, `play` takes the file that stopped part-way most recently, else the episode after the last one watched (in episode order), else the first episode or the main feature; files named as samples or extras (`Sample`, `Trailer`, `Extras`), specials (season 0) and separate sound tracks are passed over. The TV app follows the same rule, and so does the web console's **Play all**, among the files the browser can play. It resumes at the stored mark (`--start-over` plays the same file from the beginning), buffers from there as `stream` does (`--prebuffer auto|SECS`, default `auto`; `0` turns it off), and prints the URL, or with `--exec` (or `SEEDPIPE_PLAYER`) starts the player and waits for it. In the command, `{start}` is the resume point in seconds; without it, mpv, VLC, IINA and MPlayer get their own start option.

```bash
seedpipe play "the show" --exec mpv
seedpipe play 3fa9 E03 --start-over --exec 'vlc --fullscreen {url}'
```

`--base-url` sets the player-facing address when it differs from the management address. Replace old `?token=` URLs with newly issued playback links.

### Remote access

To reach a desktop or NAS daemon from a phone or another network, pick one:

- **Same LAN.** `--lan-control` with a token and `--listen 0.0.0.0:7373`, then pair the phone with the QR code (see [Web console](#web-console)). A build with the `mdns` feature (`cargo build --release -p seedpipe --features mdns`, Unix only, off by default) also takes `serve --mdns`, which advertises the HTTP listener as an `_http._tcp` service named `seedpipe on HOST` at `HOST.local` (with `path=/ui` when the console is on the LAN), so phone apps that browse the LAN list it, and the console then answers that name too, such as `http://nas.local:7373/ui`. Otherwise the console answers IP addresses only. Plain HTTP carries the token, session cookie and pairing code in cleartext, so use it on a network you trust.
- **Same LAN, HTTPS.** Add `--https-listen 0.0.0.0:8443 --tls-self-signed` (see [TLS and token auth](#tls-and-token-auth)): the API, playback and pairing work over TLS without a CA, for clients that pin the certificate's fingerprint, which the QR code carries as `&https=PORT&fp=…`. The console answers over HTTPS too, but the QR code opens its plain-HTTP address, so it appears only when the plain-HTTP console is on the LAN too; with HTTP left on loopback there is no QR, and `seedpipe pair` refuses to print a console address a phone cannot open.
- **Tailscale (or another WireGuard VPN).** The tunnel encrypts the traffic, so plain HTTP is fine inside it. Run `serve --web-ui --lan-control --listen 0.0.0.0:7373` (or `--listen` on the machine's `100.x.y.z` address) and open `http://100.x.y.z:7373/ui`; pair with `seedpipe pair --console-url http://100.x.y.z:7373`. Use the IP: the console answers only IP addresses, `localhost` and (with `--mdns`) its own `.local` name, not MagicDNS names, so a DNS-rebinding page cannot reach it.
- **SSH.** `ssh -L 7373:127.0.0.1:7373 nas` and open `http://127.0.0.1:7373/ui` locally; nothing else changes on the daemon.
- **Reverse proxy with HTTPS** (Caddy, nginx, `tailscale serve`), for the API and playback. Point it at the loopback listener and give players its name:

  ```
  seedpipe.example.com {
      reverse_proxy 127.0.0.1:7373
  }
  ```

  ```bash
  seedpipe playback "$INFO_HASH" --file 0 --base-url https://seedpipe.example.com
  ```

  The daemon sees every proxied request as coming from loopback, so it cannot tell devices apart: management is open to anyone with the token, and wrong tokens are not rate-limited per device. Always set a long random token (`openssl rand -hex 16`) there. The daemon does not believe forwarded headers by default, so pass `--public-origin https://seedpipe.example.com` (playlists and `POST /api/v1/play` then give URLs on that origin), or `--trust-proxy` behind a proxy that overwrites `X-Forwarded-*`; otherwise playlist entries name the address the proxy connected to, which phones cannot reach. Without a token, add `--allow-host seedpipe.example.com` for tokenless playback. `POST /api/v1/play` can hold its answer for up to 65 s while a new magnet's metadata arrives (up to 120 s with `wait_seconds`), longer than nginx's default `proxy_read_timeout` of 60 s, after which nginx answers its own `504` page with no `Retry-After`; raise it (for example `proxy_read_timeout 130s;`) or send a shorter `wait_seconds`. The web console does not work behind a proxy yet: it answers only loopback and IP-literal `Host` names, so use SSH or Tailscale for it. Nor does DLNA: it refuses requests from loopback, so a proxy on the same machine that connects over loopback cannot expose it (see [DLNA for smart TVs](#dlna-for-smart-tvs)).

### DLNA for smart TVs

`serve --dlna` (or `"dlna": true` in the config file) turns the daemon into a DLNA / UPnP AV media server, so a smart TV that cannot run seedpipe itself (Samsung Tizen, LG webOS, Sony, Philips), Kodi, VLC or a phone's DLNA app lists **seedpipe on HOST** and plays from it with nothing installed. It is off until you turn it on, and needs the HTTP listener on the LAN:

```bash
seedpipe serve --dlna --listen 0.0.0.0:7373
```

The TV sees a read-only library:

- **Continue watching**, while anything is in progress: the files with a resume mark, most recent first.
- One folder per torrent, newest first, with its title from the console if you set one, holding its video and audio files in episode order (`S01E2` before `S01E10`).

Torrents are added, removed and renamed as usual (the console, the CLI, the API, Lampa); the TV only browses and plays. A stored torrent loads when the TV opens a file, as with any player. A video with an SRT subtitle named like it (`Movie.srt`, `Movie.en.srt`) gets it offered to the TV: Samsung TVs show it under the subtitle menu; others may ignore it.

**Samsung TV (Tizen).** Start the daemon on a computer on the same network as the TV (Wi-Fi or Ethernet, the same router), then on the TV press **Home** and open **Source** (called **Connected Devices** on recent models): **seedpipe on HOST** appears in the list within a few seconds. Open it, then a folder, then a file. Seeking uses byte ranges, as with any other player. The menu names differ between model years; this setup follows the DLNA conventions Samsung TVs expect (`X_GetFeatureList`, `CaptionInfo.sec`) but has not yet been tried on every model, so please report one that does not list or play it. If it does not appear:

- Check the start line `DLNA media server "seedpipe on HOST" on port 7373 at http://…/dlna/device.xml` and open that address in a browser on another device on the LAN: you should see XML. From the computer itself the answer is 403, at `127.0.0.1` and at the LAN address alike: DLNA answers neither loopback nor its own address, where a proxy on the same machine would connect from. Without a LAN address yet, or with UDP port 1900 taken, the daemon logs a warning and keeps retrying; it also follows the address when the network changes.
- Allow UDP port 1900 and the HTTP port (TCP 7373) through the computer's firewall (macOS asks the first time; on Linux, for example, `sudo ufw allow from 192.168.0.0/16 to any port 1900 proto udp` and the same for TCP 7373).
- A router with "AP isolation" or a guest network keeps the TV and the computer apart: use the main network.
- Restart the TV, or restart the daemon: it announces itself again at start.

What the TV can play is up to the TV: seedpipe does not transcode, so a codec or container the TV's own player does not support fails there as it would from a USB stick.

Two TVs or more can watch at once; every stream goes through the same RAM cache and health reporting as any other player.

**The Android TV app.** The TV app has the same server built in, off by default: on the box or TV that runs Seedpipe, turn on **Settings > Phone and service > DLNA for smart TVs**. Other TVs on the network then list **seedpipe on \<name\>**, after the device name in that TV's settings (or its model), and play from it as above. See [Android TV](android-tv.md).

**Docker and VMs.** Discovery is multicast, which a Docker bridge network does not carry: to use `--dlna` in a container, add it to the command (`serve --no-upnp --dlna`) and give the container host networking (`--network host`, or `network_mode: host` in place of `ports` in Compose; Linux only), or the TV will not see it even though the HTTP port is published. A VM needs a bridged network adapter, not NAT.

**Security.** DLNA has no passwords, so turning it on shows the library's titles and file names, and **Continue watching** (what you are in the middle of, most recent first: viewing history), to every device on the LAN and lets any of them play it, with no token, whatever `--token` and `--lan-control` say. SSDP announces to the whole network the server's name, address and port, a fixed device ID and the operating system family and seedpipe version (for example `linux/1.0 UPnP/1.0 seedpipe/0.1.0`). Everything else stays as it was: DLNA cannot add, remove or change anything, the management API is still loopback-only or token-protected, and the media links it hands out never carry the token. It answers only private and link-local addresses, never loopback nor its own advertised address (a reverse proxy or tunnel in front of seedpipe on the same machine connects from one of those on behalf of anyone, so it cannot expose DLNA; one that connects from another private address of the machine, such as a Docker bridge gateway, is not caught; and a DLNA player on the same machine cannot use it), and only requests addressed to the IP address and port it advertises (as TVs do), so a web page cannot reach it through DNS rebinding. A Browse returns at most 200 entries at a time (TVs page through bigger folders). Media links are signed with a key for DLNA only and name one file each; they expire within two days, and the TV gets fresh ones each time it opens a folder. Use it on a home network you trust, not on public Wi-Fi.

## Troubleshooting

**Start with `seedpipe doctor`.** It checks this machine (the config file, whether serve's HTTP and BitTorrent ports are free, the state directory, the open-file limit and the cache against memory, and which of DHT, UPnP, NAT-PMP/PCP and LSD `serve` would use) and the daemon the client commands reach (whether it answers and accepts the token, its version, persistence, BitTorrent port and free disk space). Give it the same `--server`, `--token` and `--allow-http` as the failing command, or `--profile tv` on a small device. `seedpipe config show` prints the settings `serve` and the client commands would use and where each comes from; `seedpipe config show --remote` prints a running daemon's engine settings. `seedpipe doctor` and `seedpipe config show` also report any size, port, peer target, timeout or rate limit, from the environment or the config file, that `serve` would refuse.

**Logs.** `serve` logs to stderr, warnings only; `-v` adds info, `-vv` debug. `--log-file PATH` appends to a file instead, starting one level higher (info). Where they end up depends on how the daemon runs:

| Run by | Logs |
|---|---|
| A terminal | That terminal (`stream`'s live status sends them to `seedpipe.log` instead; see [One-shot streaming](#one-shot-streaming)) |
| `seedpipe service install`, Linux | `journalctl --user -u seedpipe` |
| `seedpipe service install`, macOS | `~/Library/Logs/seedpipe/serve.log` |
| The system unit | `journalctl -u seedpipe` |
| `brew services` | `$(brew --prefix)/var/log/seedpipe.log` |
| Docker | `docker logs seedpipe` |
| NSSM | The `AppStdout` file you set |

To raise the level of a service, add `-v` to its `serve` options (for example `seedpipe service install -- -v --web-ui`).

**The daemon cannot be reached** (exit status 69). Start it with `seedpipe serve`, or check `--server` (or `SEEDPIPE_SERVER`, or `client.server` in the config file): without them, the client commands go to the address the config file's `listen` gives (a wildcard one such as `0.0.0.0:7373` over loopback), else `http://127.0.0.1:7373`. From another device, the daemon must listen on a LAN address (`--listen 0.0.0.0:7373`), and management over plain HTTP needs `--lan-control` on the daemon and `--allow-http` on the client; see [API only, console, LAN control](#api-only-console-lan-control).

**`403` with `host-not-allowed`.** Without a token, the API answers only requests addressed to `localhost` or an IP address, and playback also local names (a single label, or one ending in `.local`, `.lan`, `.home.arpa` or `.internal`), so a DNS-rebinding web page cannot reach them. Use the IP address, or give the daemon a token (the rule holds only on a daemon without one); to play without a token under a host name, allow it with `--allow-host` (or `--public-origin` behind a reverse proxy). Adding a torrent with `GET /stream?temporary=true` is stricter: without a token it needs `localhost` or a loopback address such as `127.0.0.1`. The web console answers a plain `403` to a host name it does not accept, and to other devices over plain HTTP without `--lan-control`; see [Remote access](#remote-access).

**No peers, or playback starts slowly.** `seedpipe status INFO_HASH` shows the torrent's peers (connected, seeders, and known: every address trackers, the DHT and other peers have named), how its connection attempts ended (and how many connected, by where the address came from: trackers, LSD, PEX, DHT and so on) and the download rate, and the web console says when a stream has found no peers for 15 seconds. Check that the torrent still has seeders (`seedpipe ls` and the console show connected seeders) and that `seedpipe doctor` reports DHT on and the daemon listening on its BitTorrent port. Seedpipe always dials peers itself; to let peers connect in as well, the BitTorrent port must reach this machine: UPnP or NAT-PMP/PCP map it on routers that support them, otherwise set a fixed `--bt-port` and forward it, TCP and UDP, on the router (6881 in the Docker image) and allow it through the firewall. See [Outbound-only mode](#outbound-only-mode) when no port could be bound. For a stall, `seedpipe status INFO_HASH --debug` (or **Debug report** in the console) prints the scheduler's report to attach to a bug report.

**A smart TV does not list the DLNA server.** See the checklist under [DLNA for smart TVs](#dlna-for-smart-tvs).
