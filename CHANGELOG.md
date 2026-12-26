# Changelog

Every user-visible change to seedpipe: the binary and daemon, the REST API,
the web console, the Android TV app and the Lampa plugin. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html) as described in
[docs/release.md](docs/release.md#versioning). From 1.0, the `/api/v1` REST
API, the CLI flags, the configuration and the storage format stay compatible
within a major version: a minor version adds, a patch version only fixes.

A release's notes on GitHub are its section below, so add an entry under
**Unreleased** with each change, and rename the section to the version and
date when cutting the release.

## [Unreleased]

### Added

- The TorrServer-compatible `/stream` endpoint accepts a percent-encoded magnet
  in `link` for a Basic-authenticated direct play, registering the torrent
  temporarily before streaming the requested file. PidTor NextGen's
  client-side TorrServer path uses this form; hash-only stream URLs remain
  registered-torrent lookups and never add.
- The Android app's Home has **Remove all** below the last row: it removes
  every torrent shown there at once, after asking. On a category tab or with a
  search it removes only the ones shown.
- The web console's library has **Remove all** below the list: it removes
  every torrent shown there at once, after asking. With a category or a
  search it removes only the ones shown.

### Changed

- The web console keeps a browser signed in for 90 days after its last use
  instead of an hour, so a phone is paired once and then just opens the
  address. A new token, or **New sign-in code** in the Android app, still
  signs every browser out.

## [1.5.1] - 2026-12-22

### Added

- When another app, such as NUM, hands the Android app a magnet link or a
  `.torrent` file, the **Add torrent?** question now also offers **Play**: it
  adds the torrent and starts playing at once, from the file the torrent's
  main button would choose. **Add** still only adds it.

### Changed

- The Android app says "this device" instead of "this TV", in every language,
  as it also runs on phones and tablets: the notification, the **Phone**
  screen, **Start with the device** (was **Start with the TV**) and the other
  settings. The Lampa plugin's address hint says the same.

### Fixed

- Lampa no longer says plugins failed to load when Seedpipe on the same
  Android device was not running as Lampa started. Lampa then runs the
  plugin's saved copy, which works, so the plugin replaces that notice with
  "Seedpipe is not running. It starts when you choose a torrent." Other
  plugins that failed are still named.
- The Android app lists every installed video player again when a default
  browser is set. Before, Android left out players that open any web link,
  such as Vimu, VLC and Just Player, and Seedpipe offered only the browser
  or a file manager's player.
- The Android app's streaming statistics (on a torrent's page and while it
  buffers) put a value under its label when both do not fit, on a phone or
  tablet or with a long translation. Before, the value squeezed its label to
  one letter per line.

## [1.5.0] - 2026-12-22

### Added

- Videos played from [Lampa](docs/lampa.md) through Seedpipe no longer get
  Lampa's advert, as with TorrServe. The plugin enters Seedpipe's address
  under Lampa's **Settings > TorrServer > Other torrent server** (in Lampa
  builds from 22 December 2026 on) and updates it when the address changes.
  An address you typed there yourself is kept.

- The Android TV app's Settings screen has **Download limit** and **Upload
  limit**, as the web console and API do. A choice applies at once, with no
  restart.

- The Chrome extension connects without typing the token: press **Connect**
  in its settings and select **Allow** where Seedpipe shows the same number
  (the TV app, the web console or `seedpipe access NUMBER`). A server without
  access requests still takes a typed token.

- French and Simplified Chinese for the web console, player, API errors,
  Android TV, Chrome extension and Lampa plugin.

- Ukrainian and Belarusian for the web console, player, API errors, Android TV
  and Chrome extension. The Lampa plugin adds Belarusian alongside Ukrainian.
  Choose **Extension language** in the extension settings to override Chrome.

- The web console now has a **Language** menu on the sign-in page and in the header.

- [Lampa](docs/lampa.md) connects without typing the token. The first torrent
  you select asks Seedpipe for access: choose **Allow** in the question that
  opens over Lampa on the same Android TV, in the TV app, or in the web
  console, where the same two-digit number shows. On the TV this also turns on
  **Web apps** and, for Lampa on another device, **Control from network**,
  without a restart. `seedpipe access` lists and allows requests from the
  command line, and other apps can ask through `POST /api/v1/access/ask`.
- The TV app's **Phone** screen shows the address of the Lampa plugin, for this
  TV and for other devices.
- Selecting a torrent in [Lampa](docs/lampa.md) on the same Android TV can
  now start Seedpipe if it has stopped, whether or not **Web apps** is on. The
  plugin waits for the engine and continues the selection in Lampa.

### Changed

- `seedpipe play`, **Play all** in the web console and the TV app's main
  button now choose where a torrent starts by one rule: the file after the
  last watched, else the first episode or the film. Files named as samples or
  extras, specials and separate sound tracks are passed over.
- `POST /api/v1/play` and `GET /stream?link=` without `file`, and the Chrome
  extension's **Add and play**, now start where `seedpipe play`, the web
  console and the TV app do: the file stopped part-way most recently, else the
  one after the last watched, else the first episode or the film. They used to
  pick the largest media file, and the extension had a rule of its own.
- TV app: adding a torrent no longer asks for its category. Turn the question
  back on with **Settings > Library > Ask for a category**; without it, a
  torrent is added uncategorized and **Edit** sets the category later.
- A peer target of 0 (`--peer-target 0`, or `"peers": 0` in the config file)
  is refused at launch: with no peers nothing downloads. `seedpipe config show`
  and `seedpipe doctor` now report every size, port, peer target, timeout and
  rate limit `serve` would refuse, such as a cache of `1Foo`.
- `GET /api/v1/settings` reports the device's limits for the cache and the peer
  target, and the web console uses them.
- The web console says when allowing an app turned on **Control from network**.
- A device that asks for access again while its last request is unanswered
  and under 10 seconds old is told to wait (429), so repeated asks no longer
  stack new questions on the TV. Lampa waits and asks again by itself. Apps on
  the same machine as Seedpipe do not hold each other back.
- Saving settings that fail shows the same error text in the web console, the
  TV app, the API and the CLI.

### Fixed

- `seedpipe play` played an episode again after it was watched to the end in
  the TV app, the web console or Lampa, or marked watched.
- The TV app's **Play** started a sample or an extra that sorted before the
  film, and `seedpipe play` and `seedpipe stream` one that sorted before the
  first episode.
- TV app: stopping in the last minute of an episode said "Saved your place"
  though it counts as watched, offered no **Up next** and ended **Play all**.
- A clip or a song was marked watched long before its end: anything under a
  minute at once, a 3-minute song at 2:00. Under 10 minutes, only the last
  tenth now counts as the end.
- Engine settings are saved as a whole or not at all, one save at a time from
  the web console, the API and the TV app, and what needs no restart always
  applies, even when the client disconnects while saving.
- TV app: **Save and restart** sends only what you changed, so it no longer
  undoes a setting changed in the web console since the screen was opened.
- Web console: saving **Network & cache** changes only the settings you
  edited, so it no longer undoes one changed in the TV app or the API since
  the page was opened. `PATCH /api/v1/settings` does the same for API clients:
  it changes only the fields it names (`PUT` still replaces them all).
- TV app: **Save and restart** did nothing after the size of the cache burst
  was changed in the web console, and a cache or peer target above what the
  device allows always showed as waiting for a restart.
- A setting fixed at launch no longer stops the others from being saved when
  its own value is out of range, and the web console shows the launch value for
  it, not an older saved one.
- Settings asked for a restart that would change nothing: behind a SOCKS5
  proxy with a fixed BitTorrent port, or after changing a cache burst that
  stays off. `/api/v1/status` no longer reports LSD and port mapping as on
  behind a proxy or a bound interface or address, nor the DHT behind a proxy,
  where they are not used.
- TV app: **Search** finds a torrent by its words, whatever stands between them:
  "the matrix" finds `The.Matrix.1999`, by voice too. Accents no longer matter
  and the original title counts, as in the web console and the API.
- TV app: the library puts "Show 2" before "Show 10".
- The CLI matches torrent names as search does: `seedpipe play "the matrix"` finds
  `The.Matrix.1999`.
- Search folds accents and Cyrillic letters the same way in the web console,
  the TV app, the API and the CLI, and sorting by name ignores accents and
  separators.
- `seedpipe config show` and `seedpipe doctor` report a value from the
  environment that `serve` would refuse, not only one from the config file.
- A Greek title in capitals is found when typed in lower case (`ΟΔΥΣΣΕΑΣ`,
  "οδυσσεας") in the web console and the API too.
- With **Keep running in the background** on, selecting an app on the Android TV
  home screen opens the app again, not its menu (Open, Move, Remove from
  favorites). The launcher took Seedpipe's accessibility service for a
  switch-control one.
- A peer that sent requests without end and hardly read the answers could use
  up memory, by about 11 MB a second. It is now disconnected once 2048 answers
  wait for it.

## [1.4.0] - 2026-12-20

### Added

- A [Chrome extension](docs/browser-extension.md): add or play a magnet link or
  `.torrent` file from any page's right-click menu, with the page's title and
  poster, or play it without keeping it. It can also catch magnet clicks, add
  several links of a page at once, replace torrents with their new releases,
  and hold profiles for several servers. Each release attaches it as
  `seedpipe-browser-X.Y.Z.zip`, to unpack and load in Chrome. It needs Chrome
  140 or newer and a server started with a token.

- A `.torrent` uploaded as `multipart/form-data` to `POST /api/v1/torrents` can
  be temporary: the form takes `temporary` (`true` or `false`).

- `GET /stream?link=…&temporary=true` plays a magnet link that is not in the
  library without keeping it, for players and scripts that can only open a URL.
  Without the flag it still answers `404`. It needs the management token in a
  header; without a token it works only on the machine seedpipe runs on.

- **Keep torrents in Seedpipe** in the Lampa plugin's settings. Turned off, a
  torrent picked in Lampa plays without being saved: you still choose the
  file, but it stays off the Torrents page, is gone after a restart and is
  removed 5 minutes after nothing streams or prepares it. Behind it, the API
  takes `"temporary": true` in `POST /api/v1/torrents` and `POST /api/v1/play`,
  and torrent summaries carry `temporary: true` for such torrents; an add
  without the flag keeps the torrent from then on.

- Temporary torrents (added from Lampa with **Keep torrents in Seedpipe** off)
  say **Temporary · removed when idle** in the web console (card and page) and
  the TV app (Home and the detail screen). **Keep**, in the card's menu and on
  the page in the console and on the TV's detail screen, saves one as an
  ordinary torrent, as an add of its magnet link without `"temporary"` does.

- `seedpipe play SOURCE --temporary` and `seedpipe add SOURCE --temporary` play
  or add a torrent without keeping it in the library, and `seedpipe ls` marks
  such torrents `(temporary)`.

- Each release carries `seedpipe-tv-X.Y.Z-yaos.apk` for Yandex stations
  (YaOS), which refuse apps that may install other apps: the TV app without
  that permission, installed through Я.Диалоги. Its **Check for updates** and
  daily check tell of a newer release and name the `-yaos` APK to install
  instead of downloading it. It is signed with the release key, so it installs
  over earlier `-yaos` releases and over the plain APK, and the other way round.

- Each release also carries the TV app for one architecture,
  `seedpipe-tv-X.Y.Z-armeabi-v7a.apk` (32-bit, most TV boxes) and
  `seedpipe-tv-X.Y.Z-arm64-v8a.apk`, at about half the size of
  `seedpipe-tv-X.Y.Z.apk`, which stays and fits both. They install over each
  other. **Update** in the app now downloads the one for the
  architecture the installed app runs as.

### Fixed

- Several players at once could all stop for many seconds when the cache was
  full: a finished piece kept the spare memory from players that needed only a
  little more to finish theirs. It showed with large pieces and a small cache.

- A player could wait many seconds when others played the same torrent: the end
  of the piece it waited for gave way to every player that started later, most
  of all after bad data from a peer, when a piece comes from one peer at a
  time. The player that has waited longest now goes first. It showed with large
  pieces.

- TMDB posters did not show where TMDB is blocked. The web console and the TV
  app now load them from the mirror `imagetmdb.com` when TMDB does not answer,
  torrents added earlier included, and seedpipe's page in Lampa loads them as
  Lampa does its own, through its TMDB proxy setting.

- A poster address from Lampa could hold the Lampa account's email, which then
  went to the image host with each load. Seedpipe no longer keeps it, and
  removes it from saved torrents when it starts.

## [1.3.0] - 2026-12-18

### Added

- **Play all** for a torrent with more than one playable file, on the TV and
  in the web console. It starts where the main button would (the file stopped
  part-way, else the one after the last watched, else the first) and plays the
  files in order. On the TV, Vimu and MX Player get the whole list, as Lampa
  sends it, and switch episodes themselves; VLC, Just Player and other players
  get one file at a time, and the app starts the next when one plays to the
  end. The browser player goes on to the next file after a 5-second countdown
  you can cancel, and has a Next file button (Shift+N).

- The TV app installs and runs on Android phones and tablets: the same APK
  shows up among the device's apps and fits the TV screens to the display,
  full screen and in landscape. Buttons react to touch, lists keep their place
  after a change, and hints say "Touch and hold" instead of "Hold OK".

## [1.2.1] - 2026-12-17

### Added

- **Android TV: Settings > Phone and service > Keep running in the
  background**, for TVs whose firmware closes Seedpipe while another app
  (Lampa, a player) is on screen, such as TCL with its Safety Guard. It opens
  the TV's accessibility settings, where turning Seedpipe on makes Android
  keep it running and start it again. The service asks for no events and
  cannot read the screen. Off by default.

### Changed

- **Android TV: Recent stops names the TV's own cleaner.** A stop by TCL's
  Safety Guard (`tguard-kill`) now reads **Closed by the TV's cleaner (TCL)**
  instead of **Killed by the system (often low memory)**, with a pointer to
  Keep running in the background.

## [1.2.0] - 2026-12-16

### Added

- **Android TV: Settings > About > Recent stops** shows since when the app
  runs and when and why Android says it last stopped (low memory, a crash, an
  update), on Android 11 and later, to include in a problem report.
- **Web console: Settings > About lists Recent warnings**, the last 40
  warnings, errors and notes (started, memory pressure) with their age, on
  every build, and **Previous run**, the same for the run before, with whether
  it stopped cleanly or was killed: the lines are kept in `events.log` in the
  state directory (at most 32 KiB). On the TV, About also shows **Recent
  stops**, and the app's Recent stops screen shows all three.

### Changed

- **Buffer before play is Auto by default** on the TV app, the web console,
  `seedpipe stream` and `seedpipe play`, the HTTP API and the Lampa plugin
  (`seedpipe playback` still buffers only when given `--prebuffer`). Auto waits just long
  enough for your connection: a few seconds when it is faster than the video,
  up to 30 seconds when it is slower, and it changes its mind as the speed
  does. In the simulator it starts playback 19–37% sooner than the old fixed
  10 seconds where the swarm keeps up, and it cuts pauses in the first minute
  by a fifth where the swarm is slower than the video. Fixed choices and Off
  stay. The API takes `"seconds": "auto"` and `"prebuffer_seconds": "auto"`
  (and treats a missing value as Auto), and reports `auto` and `seconds`.

- **Lampa plugin: a call that gets no answer is retried for 6 seconds**, long
  enough for Android to bring the TV app's service back, and the error then
  says which it is: **Seedpipe is not running** (open the app) or **Seedpipe
  is running but does not let this page use it** (turn on Web apps), instead
  of one text for both.

### Fixed

- **Buffer before play now buffers the seconds you choose.** The buffer was
  capped at what the memory cache holds, so on a high-bitrate file every
  setting gave the same few seconds (4 s of a 4K remux at 64 MiB). The cache
  now grows to hold the seconds asked, up to the limit of Grow the cache
  while downloading (128 MiB on TV), and the TV app, the web console and
  `seedpipe playback --prebuffer` say how many seconds the memory holds when
  it cannot hold them all. The API's prebuffer progress adds `asked_bytes`
  and `memory_limited`.
- **Playback starts sooner on torrents with large pieces and many slow
  peers.** A peer that had just connected got 8 to 16 requests before it had
  shown any speed, and up to 64 within its first second however little it
  delivered, often for the data right after the player's position, and a slow
  one then held that data back for seconds. A new peer now gets only
  its first four requests there and the rest further ahead, and its share
  grows only as fast as it delivers. In the simulator's model of an Android TV box on a 4K remux the
  first 24 MiB arrive 13% sooner, with less duplicate download.
- **Peers connect faster while a torrent has few.** Until it has half the
  peers it wants (20 on TV, 40 on desktop; before: 8 and 16), addresses that
  do not answer within half a second no longer hold up the next ones.
- **A fast stream no longer leaves most connected peers idle on torrents with
  large pieces.** With pieces over 1 MiB, a peer was judged by the time it
  needs for a whole piece, so most peers got none of a high-bitrate stream's
  readahead and the download stayed under the bitrate however many were
  connected. A peer is now judged by its share of the piece.
- **Connected peers that get no requests are replaced.** A peer too slow to
  be given work never counted as slow, so it kept its connection; it is now
  judged by the rate it has shown and replaced, one a second, while the
  stream lacks speed. Replacing stops once the player is well ahead.

## [1.1.0] - 2026-12-15

### Added

- **Public trackers for torrents that are not private.** Besides the
  trackers a link names, seedpipe now asks a built-in list of 24 public ones,
  as TorrServer does, so a link with dead trackers or none finds more peers.
  Turn it off with `--no-public-trackers` or **Public trackers** in Settings;
  it is also off while DHT is off.
- **Connection attempts by source.** `seedpipe status INFO_HASH` and the
  API's `dial_sources` show how many connection attempts went to addresses
  from trackers, LSD, PEX, the DHT and the rest, and how many of them
  connected.
- **Why a torrent has few peers.** The TV app's statistics, `seedpipe status
  INFO_HASH` and the API show how many peers are known, how many connected ones
  are seeders, and how the connection attempts ended (no answer, refused, hung
  up). The console shows the known peers too, and Lampa's loading screen shows
  them as the total.
- **Wait longer for a magnet's metadata in one call.** `POST /api/v1/play`
  now waits up to 65 s for a new magnet's metadata (past the engine's 60 s
  lookup, so a magnet nobody serves ends in `504`) instead of answering `503`
  after 20 s, and both it and `POST /api/v1/torrents` take `wait_seconds`
  (0 to 120) to wait longer or shorter; they answer as soon as the metadata
  arrives, so clients that do not retry well get a stream on slow networks.
  The Lampa plugin waits up to 90 s for a play to answer. Behind nginx,
  raise `proxy_read_timeout` above its 60 s default, or nginx ends a slow
  play with its own `504` page.

### Changed

- **Faster start for MKV files and MP4 files with their index at the end.**
  The index a player reads to seek in a file (an MKV's Cues, an MP4's `moov`
  box) is now found in the file's first bytes, fetched right after them
  alongside the start of the video, and kept while the file plays. Players
  that read it right after opening, such as ExoPlayer, no longer wait on a
  cold seek there, which took about 1 s, up to 3.5 s on a TV box; players
  that read it at their first seek get their start as fast as before. It uses the memory already set aside for the start and
  end of a file.
- **More buffer for a playing video when the swarm comes and goes.** The
  cache burst now also grows for a player reading at its own pace when the
  cache holds less than about 20 s of video ahead and the peers send clearly
  faster than it plays, and keeps that while the player reads it, even
  through a stall of the swarm. On the TV's 32 MiB a 20 Mbit/s video got
  about 8 s ahead; in the simulator, on a swarm that stalls for 15-30 s at a
  time, such a player stalled 1.2 s in 4 minutes instead of 45.6 s, holding
  68 MiB on average instead of 58 (at most 128 MiB on the TV, 256 MiB on
  desktop, only within free memory, as before).
- **A slow stream no longer fails while its data still arrives.** The stall
  timeout (`--stall-timeout`, 30 s) now counts from the last data received for
  the part the player waits on, not from the start of the wait, so a large
  piece arriving slowly is no longer cut off. A new `--stall-hard-limit`
  (`SEEDPIPE_STALL_HARD_LIMIT`, `stall_hard_limit`; 300 s) still ends a wait
  that crawls, and `/metrics` counts the failures by cause in
  `seedpipe_stream_stall_failures_total`.
- **Peer connections are encrypted where the peer supports it** (MSE/PE,
  `--encryption prefer`), in the release builds and the TV app. About 7% of the
  peers we reached in public swarms take only encrypted connections, and some
  networks slow down plain BitTorrent. Peers without it still connect in
  plaintext; `--encryption off` brings the old behaviour back.
- **Android TV: UPnP port mapping is on by default**, as on desktop, so more
  peers can connect to the TV. A saved setting stays as it is.
- **Android TV: Start with the TV is on by default.** If you never changed the
  switch, Seedpipe now starts when the TV turns on; turned off, it stays off.
- **Dead addresses hold up new connections less.** While a torrent has few
  peers, a connection attempt nobody has answered for half a second no longer
  keeps the next address waiting, up to twice the usual number of attempts at
  once. In our tests peers connected about twice as fast in the first second.
- **Small swarms lose fewer peers on weak networks.** When a torrent has no
  more addresses to try than it can dial at once, seedpipe now waits up to
  4 seconds for each to answer instead of giving up after 1.5, resends its uTP
  connection request every second, and tries an address that did not answer
  again within 4 seconds instead of up to a minute, for its first five tries.
  Big swarms keep the quick first try, also while most of their addresses
  wait to be tried again.
- **Addresses more likely to answer are tried first.** New addresses from
  trackers and the LAN go first, then ones another peer says it connected to,
  then other peers' tips, then the DHT, interleaved so DHT peers still get
  their turn early.
- **Peers are redialled the way they answered last time.** A peer that took
  only an unencrypted connection (it hung up on the encrypted one or answered
  without it) is no longer asked for encryption first on every redial, and
  one that answered only over uTP gets uTP at once instead of after TCP's
  head start. Known peers keep this across restarts; a failed
  attempt forgets it, so a peer that changed is learned again.
- **DLNA for smart TVs is in every release build.** `serve --dlna` (or
  `"dlna": true` in the config file) now works in the release archives,
  Homebrew, Scoop and the Docker image (there with host networking), not only
  in the TV app and builds from source. It stays off until you turn it on: it
  has no password and shows the library and **Continue watching** to every
  device on the network.

### Fixed

- **A stalled stream asks the trackers for more peers.** Until now it only
  redialled the peers it knew until the trackers' next interval, often half an
  hour away. A new stall now asks again, a minute after the first announce at
  the earliest, then less and less often; a private torrent's tracker is still
  asked only at its own interval.
- **Encrypted connections get through on more networks.** seedpipe now sends
  its BitTorrent handshake inside the encrypted exchange instead of after it.
  On one network that cuts BitTorrent, 81 of 423 peers answered this way and 2
  the old way. It also saves a round trip on every encrypted connection.
- **A magnet link plays from the peers that sent its file list.** seedpipe used
  to hang up on them and connect again, which often failed on networks where
  few connections get through.
- **A magnet link no longer gets stuck when a peer hangs up.** If the only peer
  sending the file list hung up part way, seedpipe asked no other peer for the
  rest and gave up after a minute. It now goes on with the next one.
- **Magnet links give up on dead addresses sooner and try failed ones again.**
  The first try waits 1.5 seconds instead of 4, and a peer that failed is tried
  again after 1, 2, 4 seconds and so on.
- **Silent peers hold up a magnet link less.** Four peers that accepted a
  connection and never answered the handshake could block the file list for 8
  seconds at a time.
- **Slow HTTP trackers are heard.** They had 2 seconds to answer; now 10.
- **Windows: incoming peers with an automatic port.** When Windows reserved the
  UDP side of the port picked, as it does for Hyper-V, WSL and Docker, seedpipe
  gave up and only made outgoing connections. It now picks another port.
- **Peers stay connected after joining a Wi-Fi network without IPv6.** macOS
  could briefly report a link-local IPv6 address there, which seedpipe took for
  a network change and dropped every peer, several times in a row.
- **Seeking during desktop HLS playback.** A seek, a resume or a change of
  audio track could fail or never start playing, most often in small films
  with a low frame rate.
- **Desktop HLS playback of films whose sound does not match the picture.**
  Films whose audio starts late, has a hole or ends early never started or
  stopped part-way, as did films whose audio runs on after the video, and
  those with 2.1 or 7.1 AAC sound. Missing sound is now played as silence,
  and 2.1 and 7.1 AAC as stereo.

## [1.0.1] - 2026-12-13

### Fixed

- **Magnet links can no longer crash the daemon.** A link whose file selection
  (`so=`) named a huge range made seedpipe abort or fail the request while
  listing the files. The selection, which seedpipe never used, is now ignored.
- **Android TV, a film's page.** Seeders and State now follow the torrent
  while the page is open, and the statistics appear when a stored torrent
  starts streaming. Buttons that do not fit on one line continue on the next
  instead of running off the screen, and the facts under the poster have the
  full width, so long Russian ones are no longer cut.
- **Android TV, Home.** The torrent count and Settings stay on screen in
  Russian and with a long search. The focused poster keeps its round corners,
  and the colour behind the title fades out on every side without stripes.
  The heading of an empty library is centred over its text.
- **Android TV in Russian.** Speeds and seconds are written "кБ/с" and "с",
  and Settings shows "Спрашивать каждый раз" for the video player.
- **Desktop HLS after a GStreamer install or upgrade.** `seedpipe serve
  --web-hls` no longer exits with "GStreamer worker check timed out" while
  GStreamer scans its plugins for the first time, which can take longer than
  the former 15 s limit, above all on macOS. It now waits up to 3 minutes,
  says so after 3 s, and stops at once on Ctrl-C or SIGTERM (`seedpipe stop`
  gets no answer until the scan ends). A conversion started just after an
  upgrade gets the same time.

## [1.0.0] - 2026-12-12

The first stable release. The `/api/v1` REST API, the CLI flags, the
configuration and the storage format are now stable: every 1.x release keeps
them compatible, and a breaking change needs 2.0. The REST API stays at
`/api/v1`, and the storage of 0.x releases opens unchanged.

### Added

- **Cache burst.** While a stream downloads as fast as the swarm delivers,
  the RAM cache may now grow above `--cache` so that slower peers have time to
  finish their pieces, and it shrinks back about 10 s after the stream stops
  downloading flat out. On desktop (`seedpipe serve` and `seedpipe stream`)
  it grows up to 256 MiB in all, and only into half of the memory the system
  has free beyond 1 GiB (checked every 5 s on Linux, including the memory limit
  of a container or systemd unit, macOS and Windows; never where memory cannot
  be read), so it shrinks again as soon as memory gets tight. The Android TV app grows it up
  to 128 MiB in all, only on a TV with at least 2 GiB of RAM that Android does
  not call low-RAM and only while more than 1 GiB is free above Android's
  low-memory threshold; it gives the memory back at once when Android asks for
  some. The burst is one budget shared by all torrents, never passes the cap
  in effect, and shrinks by dropping pieces already read. To turn it off or
  size it: `--cache-burst SIZE|off` on `serve` and `stream`
  (`SEEDPIPE_CACHE_BURST`, `cache_burst` in the config file for `serve`),
  `cache_burst_mib` in the engine settings and the web
  console (0 is off), or **Settings > Grow the cache while downloading** on
  the TV. `GET /api/v1/status` reports `cache.burst`, `GET
  /api/v1/torrents/{ih}/status` reports `cache.cap_bytes`, `cache.burst` and
  `cache.bound_readahead_secs`, `seedpipe status` shows an active burst, and
  `/metrics` has `seedpipe_cache_burst_limit_bytes` and
  `seedpipe_cache_burst_target_bytes`. The burst does not grow for a player
  in a seek storm (seeking again within 5 s and 16 MiB of its last seek) nor
  while no peer could take more requests for the pieces past the read-ahead:
  there more memory buys nothing. A file's first stream, a player that read
  on before seeking, a resume after the app's prebuffer and a player's start
  after reading the file's index at its end all count at once. In the
  simulator that holds the peak cache of a seek storm at 73 MiB instead of
  167 MiB, with throughput on fast seeders and seek times of players that
  seek every few seconds unchanged. Before it grew only for such streams,
  the burst raised peak memory while streaming: with `--cache 64MiB` the median peak was
  156 MiB on a Mac (0.7.0: 88 MiB) and 114 MiB PSS on the RT-G2 TV box (0.7.0:
  81 MiB). Now it is 84 MiB on the Mac (178 MiB for the build before, in the
  same runs) and 86 MiB PSS on the box (100 MiB), with sustained download
  unchanged within noise.

### Changed

- Faster streams from fast seeders on swarms full of slow peers. While a
  stream needs throughput, seedpipe now replaces peers far slower than the
  best ones with fresh connections, dialling seeders and peers that were fast
  before first, so the peer list fills with the fastest seeders instead of the
  first peers to connect. Replacement slows down once enough fast seeders are
  connected, and stays off while the download limit, or a link where every
  peer is about as slow, is what holds the stream back. Slow peers no longer
  hold the blocks right at the reader's position: those go to faster peers,
  and a head block stuck on a slow peer is moved or fetched again from a
  faster one. `GET /api/v1/torrents/{ih}/status` reports `peers.dropped_slow`,
  `requests.rescue_retracts` and `requests.rescue_dups`. Together with the
  95% read-ahead and the cache burst below, sustained download on the public
  Ubuntu swarm went from 15.2 to 37.7 MiB/s on a Mac and from 7.6 to
  11.0 MiB/s on the RT-G2 TV box (medians of cold runs; TorrServer: 52.3 and
  10.4 MiB/s). See [docs/vs-torrserver.md](docs/vs-torrserver.md).
- A stream that reads as fast as the swarm delivers may now read ahead into
  95% of the cache instead of 80%, so more slow peers can finish their pieces
  in time. The cache cap still holds.
- Faster seeks on slow swarms. Right after a seek the first 4 MiB are spread
  block by block over the fastest peers, a slow peer is no longer given
  several pieces at once that it cannot finish in time, and blocks the reader
  will soon need are moved or fetched again from faster peers when a slow one
  holds them up. In the simulator, a player that seeks with an open range
  (`Range: bytes=N-`, as VLC and most players do) waits about 13% less at the
  median on a slow TV swarm (1.27 s to 1.11 s). A client that seeks with a
  closed range (`bytes=a-b`) now gets only that range fetched, with no
  readahead past its end, and waits about 40% less (1.27 s to 0.76 s). A
  client that reads a file in back-to-back closed chunks keeps its full
  readahead. Measured on the RT-G2 TV box before the read-ahead gate below,
  the median seek went from 2.48 s to 1.95 s with open ranges (TorrServer:
  1.28 s, still faster; the gate then brought it to 0.98 s) and from 2.44 s
  to 1.18 s with closed ranges (TorrServer: 1.30 s); on a Mac, from 0.41 s
  to 0.19 s (TorrServer: 0.10 s).
- Faster open-range seeks on the Android TV app. After a player seeks with an
  open range (`Range: bytes=N-`, as VLC, MX Player, Just Player and
  ExoPlayer-based players do), seedpipe now fetches only the first 4 MiB past
  the new position, and widens the read-ahead as the player reads on (fully
  after 3 s), so the read-ahead no longer competes with the bytes the player
  is waiting for. On a link faster than the swarm (once a torrent has
  downloaded at more than 14 MB/s) the read-ahead stays as it was: there it
  only added duplicate requests. A file's first request, closed ranges and players that read
  in back-to-back chunks are unaffected. In the simulator of the RT-G2's slow
  swarm the median open-range seek drops by 30% (1.12 s to 0.79 s; 1.27 s to
  0.88 s with the box's Wi-Fi modelled) and a 4 MiB seek downloads about 40%
  less, while a player that reads 32 MiB after each seek fills its buffer
  about 1% later. On the RT-G2 TV box the median open-range seek went from
  1.68 s to 0.98 s (TorrServer: 1.22 s, now even within noise; TorrServer's
  tail is shorter, 1.62 against 1.74 s at the 90th percentile) and a 4 MiB
  seek downloads 9 MiB instead of 21 MiB; closed ranges and sustained speed
  did not change. Desktop keeps its
  read-ahead: there the gate slowed a player filling its buffer after a seek
  by 11-17%, so open-range seeks on a Mac are unchanged (0.19 s; TorrServer:
  0.12 s). See [docs/vs-torrserver.md](docs/vs-torrserver.md).
- The Android TV app targets Android 17 (API 37). On Android 17 and later it
  asks at launch for **Nearby devices** (local network access), which phones,
  the API, DLNA and LSD need there; if declined for good, it says how to allow
  it in Android's settings and does not ask again. Playback on the TV works
  either way.
- The web console's player uses hls.js 1.7.5 (was 1.6.19) and its icons
  Lucide 1.90 (was 1.86).
- Rust dependencies updated to their latest compatible releases (among them
  serde 1.0.230, hyper 1.13.1, rustls 0.23.49, socket2 0.6.7, chrono 0.4.46
  and leaky-bucket 1.1.4).

### Fixed

- The Android TV app's Home screen no longer draws a dark line across the
  bottom of the poster rows: the rows now fade out at the screen edge.

## [0.7.0] - 2026-12-09

### Added

- Desktop HLS on the REST API, so web apps on another origin can play MKV
  files as they play `/stream` links: `POST
  /api/v1/torrents/{ih}/files/{file}/hls` starts a session, `GET`/`DELETE
  /api/v1/hls/{id}` and `POST /api/v1/hls/{id}/rate` follow it, and `GET
  /api/v1/torrents/{ih}/files/{file}/tracks` lists the audio tracks to choose
  from. The manifest, segments and subtitle tracks are served at signed
  `/hls/{id}/{expires}/{signature}/…` paths that need no token (hls.js and
  `<video>` cannot send one) and are covered by `--cors-origin`. `GET
  /api/v1/status` reports `hls`. See
  [Desktop HLS](docs/http-api.md#desktop-hls).

### Changed

- `--web-hls` no longer requires `--web-ui`: the API can use HLS without the
  console.

### Fixed

- `seedpipe-hls service install` from Homebrew points the service at the
  `opt/seedpipe-hls` link instead of the versioned keg, so the service keeps
  working after `brew upgrade`, as it already did for `seedpipe`.
- `serve --help` marks its `ls … --allow-http` example as a client command run
  from another device: `--allow-http` is not a `serve` option.

## [0.6.1] - 2026-12-09

### Added

- Opt-in `seedpipe-hls` packages for Homebrew and Scoop, built from the desktop
  HLS archives. Homebrew installs the GStreamer the worker links against;
  Scoop installs GStreamer from the Extras bucket.

### Fixed

- A torrent actor's panic is counted once its restart has finished, so a
  message sent right after the count moves reaches the restarted actor
  instead of being dropped with the old one's inbox.

## [0.6.0] - 2026-12-08

### Added

- Desktop Web UI playback for supported MKV files through the optional HLS
  worker. H.264 and HEVC video pass through, and supported incompatible audio
  tracks convert to AAC.
- One browser player for direct and HLS playback, with audio selection,
  embedded text subtitles, movie-time seeking, and optional torrent
  statistics and media details.
- Optional desktop release archives with matching Seedpipe and HLS worker
  executables for macOS, Windows, and Linux x86-64 and ARM64.

### Changed

- Library cards and Continue Watching open the file picker before playback.

### Fixed

- On macOS, DHT discovery briefly retries a receive that reports an unavailable
  local address. Seedpipe rebinds the socket if the address stays unavailable.

## [0.5.2] - 2026-12-06

### Fixed

- Android TV now serves the API reference and its assets over HTTPS at the
  certificate hostname configured in **Network access**. The API reference
  link in the HTTPS console works with the TV's existing settings.

## [0.5.1] - 2026-12-06

### Fixed

- Android TV HTTPS setup now detects the hostname when the imported certificate
  has one concrete DNS name. Import the certificate chain and key to enable HTTPS
  on port 7374 by default. Allowed web origins start empty and can be added later
  from the HTTPS console, which also lets you replace the certificate and key
  or change the HTTPS port. Advanced settings on the TV allow manual hostname
  and port entry for other certificates and setups.

## [0.5.0] - 2026-12-06

### Added

- Android TV: **Settings > Phone and service > Network access** adds an HTTPS
  listener with your own certificate and a list of allowed web origins, so a
  web app on an `https://` page can use the TV's Seedpipe. It applies without
  a restart, and a refused certificate or busy port leaves the working
  listener as it was. The TV's web console has the same settings over HTTPS,
  and apps on the TV can use `GET` and `PUT /api/v1/network-access`.
- Android TV and Lampa can prepare a selected file in the RAM cache before
  playback, inspect media details, and continue a single-file movie from
  another release after confirming it is the same cut. A known duration
  difference greater than 30 seconds stops the transfer.
- The media-info API reports embedded Matroska and WebM tracks when their
  headers are cached, including declared languages and HDR transfer
  characteristics when available.

### Fixed

- The DHT receive loop on Unix keeps running after transient ICMP errors
  from individual datagrams, which can occur after sleep or a network change.
- The optional Unix mDNS responder decodes compact IPv4 netmasks correctly,
  including shortened masks returned by macOS.
- A request whose connection opened just as the engine restarts or stops is
  answered instead of being closed without a response.

## [0.3.1] - 2026-12-05

### Fixed

- Corrupt-data defence: a piece that keeps failing its hash check is fetched
  with the first version's rules again. In 0.2.0 and 0.3.0 the blocks already
  in were dropped whenever the turn passed to another peer, which made honest
  swarms slower; now they are kept, and a much faster peer can still take the
  piece over. A peer can no longer keep restarting or spoiling such a piece by
  reconnecting: takeovers it lost count against its connection slot, which a
  peer reconnecting into it inherits, and, once it disconnects, against its
  address (for a peer that connected to us, its IP and the listen port it
  announced), so after two it takes the piece over no more.

## [0.3.0] - 2026-12-05

### Added

- An update check: `seedpipe serve`, and the engine in the TV app, ask GitHub
  for the latest stable release 3 minutes after start and then once a day
  (`GET api.github.com/repos/lieranderl/seedpipe/releases/latest`, with a
  User-Agent of `seedpipe/` and the version, through `--proxy` or `--bind-*`
  like tracker traffic). Only the version is read, and nothing is downloaded or
  installed. On by default.
- When a newer release is out, the web console shows a notice on the library
  page (dismissed per version) and a row under **Settings > About**,
  `GET /api/v1/status` reports it as `update`, and `seedpipe status` prints a
  line with the release's page.
- Turning it off: `serve --no-update-check`, or `"no_update_check": true` in
  the config file (`--update-check` overrides the file); or the saved engine
  setting `update_check`, as **Check for updates** in the console's
  **Network & cache** or `PUT /api/v1/settings`, which applies at once.
  `seedpipe doctor` and `seedpipe config show` list it.
- The TV app shows a notification, once per version, when the engine finds a
  newer release; selecting it opens the update offer. The app now asks for
  `POST_NOTIFICATIONS`, on Android 13 and later only once an update is known.

### Changed

- The TV app's **Settings > About > Check automatically** is now the engine's
  update check, on by default (it was the app's own check, off by default).
  **Check for updates** and the download, verification and install after
  **Update** are unchanged.
- PRIVACY.md describes the update check: what GitHub receives, when, and how
  to turn it off.

## [0.2.0] - 2026-12-05

### Added

- The TV app updates itself: **Settings > About > Check for updates** finds the
  newest stable release on GitHub, downloads its APK, checks it against the
  release's `SHA256SUMS` and the installed app's signing key, and hands it to
  Android's installer, which asks to confirm. **Check automatically** (off by
  default) checks once a day and offers each new release once. The app now
  asks for `REQUEST_INSTALL_PACKAGES`; see PRIVACY.md.

### Changed

- UPnP port mapping now maps the BitTorrent port for uTP (UDP) as well as TCP,
  so peers outside the LAN reach seedpipe over uTP on routers that only speak
  UPnP. Routers list the mappings as `seedpipe/vX.Y.Z` instead of `rust UPnP`.
  The mapping is made on every gateway that answers, leased for an hour and
  renewed every 30 minutes (it was renewed every 30 seconds, with a LAN search
  every minute), and removed when seedpipe stops or the network changes.
- Faster stream start: an address the engine has never reached gets a short
  first dial (1.5 s instead of up to 10 s), and peers that answered the
  metadata lookup are dialled first. On an armv7 TV box the first 16 MiB of a
  stream arrived in a median of 1.7 s, against 4.4 s in 0.1.0.
- Corrupt-data defence: when a piece fails its hash check twice with several
  peers involved, the peers that fetch it again take turns that the scheduler
  assigns, and blame follows those turns. A peer can no longer frame an honest
  one, or stall the piece by withholding blocks, and a much faster peer can
  still take the piece over.

### Fixed

- The NAT-PMP/PCP mapping nonce is random, as RFC 6887 asks; it was derived
  from the peer ID, which every peer and tracker sees.

## [0.1.0] - 2026-12-04

The first public release, 0.1.0.

### Added

- `seedpipe stream`: play a magnet, `.torrent` file or info hash in VLC, mpv,
  IINA or any player that opens HTTP, with seeking while pieces arrive.
- `seedpipe serve`: a daemon with a CLI, a REST API under `/api/v1`
  ([docs/openapi.yaml](docs/openapi.yaml)) and a browser console.
- A capped RAM piece cache (64 MiB on desktop, 32 MiB with the TV profile);
  media is never written to disk.
- Playback health: buffering shows the rate the file needs against the rate it
  gets, and each stream is reported as `ok`, `marginal` or `too slow`.
- Byte-range HTTP, M3U playlists and sidecar subtitles (SRT, WebVTT, ASS/SSA).
- Resume positions, watched state and next episode, shared by the CLI, the web
  console, the TV app and the Lampa plugin.
- A control plane safe to leave running: loopback-only management unless LAN
  control is turned on with a token or HTTPS, signed expiring playback links,
  DNS-rebinding and cross-site guards, and phone pairing with a one-time code
  or QR.
- Wrong token guesses are limited to about one a second per client, both from
  other devices and from browser pages on the same machine (cross-site
  requests, counted per page origin).
- `.torrent` links added by a client are fetched only from public addresses;
  `serve --fetch-private` allows loopback and LAN hosts such as a Jackett or
  Prowlarr on the LAN.
- `--cors-origin` for web apps such as Lampa, HTTPS with your own certificate
  or a self-signed one (`--tls-self-signed`), `seedpipe service` (a systemd
  user unit or a launchd agent) and `seedpipe doctor`.
- Optional build features, off in the release archives, Homebrew, Scoop and
  the Docker image: `proxy` (`--proxy`, `--bind-interface`, `--bind-address`),
  `mse` (`--encryption`), `blocklist` (`--blocklist`), `mdns` (`--mdns`, Unix
  only) and `dlna` (below; the TV app includes it).
- Prometheus `/metrics` with peer, scheduler, cache, stream-health and HTTP
  families.
- The Android TV app, with the same engine inside, and the Lampa plugin.
- Release archives for Linux (x86_64, aarch64, armv7, i686, riscv64), FreeBSD
  (x86_64), macOS (universal) and Windows (x86_64, ARM64), the Android
  command-line binary, the TV APK, and Homebrew and Scoop manifests
  (`brew install lieranderl/seedpipe/seedpipe`, the `lieranderl/scoop-seedpipe`
  bucket), with `SHA256SUMS` and build provenance attestations. Every archive,
  the TV APK and the OCI image carry `THIRD-PARTY-LICENSES.txt`, the licenses of
  the crates and assets built in; the TV app shows it under Settings > About >
  Open-source licenses.
- The OCI image `ghcr.io/lieranderl/seedpipe` for `linux/amd64`,
  `linux/arm64` and `linux/arm/v7`, a Docker Compose file
  (`packaging/docker/compose.yaml`) and `make image` to build it locally. The
  image needs a management token to start.
- One default port, 7373, for the desktop daemon and the TV app (the TV app
  falls back to 7374-7380 when another app holds it).
- `serve --dlna` (the `dlna` build feature): a read-only DLNA / UPnP AV media
  server, so smart TVs (Samsung, LG, Sony), Kodi and VLC on the LAN can browse
  the library (Continue watching, then each torrent's files in episode order)
  and play it with nothing installed, with SRT subtitles for Samsung TVs. It has
  no authentication, as DLNA has none, and shows Continue watching (viewing
  history) to the whole LAN: see SECURITY.md and PRIVACY.md. It answers only
  other devices on the LAN (never loopback or the machine's own address), only
  at the address it advertises, and follows the LAN address as it changes. Release binaries and the Docker image are built without it; the
  TV app has it behind **DLNA for smart TVs**, off by default.
- [PRIVACY.md](PRIVACY.md), [SECURITY.md](SECURITY.md) and
  [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).
