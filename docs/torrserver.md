# Native TorrServer compatibility

This optional compatibility surface makes the existing Seedpipe engine available to TorrServer clients under `/torrserver`. It is not a second BitTorrent implementation or an HTTP-to-HTTP proxy. The old Seedpipe `/api/v1` API, signed playback links, web console and `seedpipe.js` plugin remain separate, unchanged entry points.

## Setup

1. Keep the existing daemon configuration and authentication. For remote use configure `SEEDPIPE_TOKEN` and an HTTPS listener with a certificate trusted by your playback devices (see [the user guide](guide.md)).
2. Supply both `SEEDPIPE_TORRSERVER_USER` and `SEEDPIPE_TORRSERVER_PASSWORD` in the daemon's private environment. Choose a separate strong password; do not put it in a URL, repository, public log, or shell history. Remove both variables to disable the compatibility surface.
3. Set the TorrServer address in Lampa to the daemon's HTTPS origin followed by `/torrserver`, for example `https://seedpipe.example.org:7443/torrserver` (no trailing slash). Enable TorrServer authentication and enter the compatibility username and password. Never use public plaintext HTTP for these credentials. Actual loopback is the exception for local use.
4. If Lampa runs from a different web origin, configure that specific origin using Seedpipe's existing `--cors-origin` mechanism. Do not rely on arbitrary origins or reverse-proxy forwarded headers to grant remote management.

The compatibility credential is separate from the native management token. The native token and native signed playback paths still use Seedpipe's existing authorization and expiration rules. The native access restrictions are not disabled by enabling this adapter.

### Ordinary Basic login and playback

The server address, username and password are the only user-facing settings. A native player that forwards HTTP Basic for media needs no other configuration: direct `GET`/`HEAD /stream/...?link=...&index=...&play` and `/play/<hash>/<1-based-id>` support authentication, Range and seeking.

There is an important difference between upstream TorrServer and secure Seedpipe. As of the [upstream stream handler](https://github.com/YouROK/TorrServer/blob/68194eaec150a87abbae8df495d25498d5b8be27/server/web/api/stream.go), upstream permits streaming a torrent already known to the server even without an Authorization header. An infohash is public content identity, not a password. Stock Lampa sends Basic for its API requests (see `src/utils/reguest.js`) but constructs media URLs with only hash and file index (`src/interaction/torserver.js`); its HTML video and external-player bridges do not universally forward the Basic header. Seedpipe does not copy that anonymous playback exception.

The authenticated `add`/`get` response now includes `play_url` on each non-padding `file_stats` row: a short-lived URL relative to the configured TorrServer base, e.g. `play/<hash>/<1-based-id>?playback=<temporary-signature>`. It is automatically signed for exactly one file, expires after four hours, requires no prior prebuffer, and is invalidated by a new compatibility signer at daemon restart. It accepts GET/HEAD and byte ranges, not management routes or arbitrary hashes, and an explicitly incorrect Authorization header is not rescued by the URL. The signature is independent of the native token and does not reveal the username/password. Clients holding Basic can keep using ordinary play directly. Do not retain signed URLs in shared player history or access logs; they are live file capabilities until expiry.

For Lampa versions that lose Basic at media dispatch, the repository supplies [a small client bridge](../compat/lampa-simple-basic.js). Include it once in the existing Lampa integration or plugin bundle (no new user field, no secret in its source). It uses the existing authenticated `Torserver.files` response and substitutes the final `Torserver.toPlayUrl` media URL; optional existing preload remains optional and standard TorrentServer nodes work unchanged. It does not read the user's login/password, and clears cached media capabilities on profile/server/auth changes, including in-flight responses. A device without the bridge and without native Basic forwarding is **not** guaranteed to play: install the bridge within the client integration or use a player that supports Basic directly. The bridge's contracts and actual source snapshot were tested, not a physical TV; external Apple multi-file playlist handling or third-party subtitle launchers may need their own final URL conversion. Reopen the ordinary file list if an old link has expired.

An administrator serving **only** the compatibility API on a dedicated HTTPS origin/port may map that origin's root and every compatibility request to the internal `/torrserver` namespace. Use that ordinary root address in Lampa (e.g. `https://seedpipe.example.org:19444`), not a special key path. This avoids interfering with existing native console paths such as `/settings` and `/torrents`. Use a real local loopback peer behind the TLS terminator or actual TLS to a remote backend; arbitrary forwarded headers do not establish HTTPS or trust. See [TorrCatalog integration note](../compat/torr-catalog-basic.md).

The earlier optional `SEEDPIPE_TORRSERVER_PLAYER_KEY` mode remains for backward compatibility only. It required a separate secret URL and authenticated preload; **do not configure it for the ordinary Basic workflow**. Existing users of that opt-in path may migrate to the normal URL and client bridge after verification. Never place the master Basic password, native token, or any persistent key in a shared plugin script or log.

## Compatibility scope

The compatibility surface targets the stock Lampa TorrServer workflow; it is not a claim of full equivalence to Go TorrServer. It also accepts the magnet-bearing `/stream` links that PidTor NextGen's client-side TorrServer path builds.

| Request relative to `/torrserver` | Contract |
| --- | --- |
| `GET /`, `GET /echo` | Connection checks |
| `POST /settings` action `get` | Read-compatible settings, including actual engine cache size; engine configuration stays native |
| `POST /torrents` actions `add`, `get`, `list`, `rem`, `drop` | Use existing engine library, torrent lookup and handles. `add` supports native valid magnet/HTTP(S) torrent links; `drop` is a playback/prebuffer lifecycle operation, not a request to erase a saved torrent. `rem` is the explicit removal operation. |
| `GET /stream/<filename>?link=<info-hash-or-magnet>&index=1&preload` | Begin or refresh the real prebuffer; compatible fields are derived from actual state |
| `GET /stream/<filename>?link=<info-hash-or-magnet>&index=1&stat` | Report actual prebuffer and torrent statistics |
| `GET`/`HEAD /stream/<filename>?link=<info-hash-or-magnet>&index=1&play` | Use the native media reader and byte-range machinery |
| `GET`/`HEAD /play/<hash>/<1-based-id>` | Direct Basic-authenticated or automatically signed single-file playback, native Range reader; no preload required. |
| `GET`/`HEAD /download/<size>` | Synthetic transfer for the client speed test; this measures HTTP transfer, **not** torrent swarm performance |
| `/gst/echo` | GStreamer is not part of this adapter |

Lampa's action POSTs send JSON text, including from code paths with form-style content types. Files on this surface retain TorrServer's one-based IDs, even if a padding entry is excluded; native `/api/v1` file indices remain zero-based. The display filename is not a local filesystem path. Invalid indices, missing torrents, unsupported actions, untrusted requests and failed metadata retrieval must remain errors, not successful empty responses.

For `/stream`, `link` may be either the stock 40-character hex info hash or a percent-encoded magnet URI. A magnet URI from PidTor NextGen's direct client TorrServer path is temporarily registered before its requested file is streamed, just as the native `GET /stream?...&temporary=true` shortcut does. This add requires a Basic-authenticated request; the optional player-grant namespace cannot use its `AuthorizedPlay` exemption to start a new download. Hash-only URLs still address registered torrents only and never add. Percent-encode the magnet as one parameter, otherwise its trackers are lost at the first `&`.

Cache and viewed features are derived from native state rather than invented statistics. Full Go TorrServer settings, search backends, exact Go cache internals, and arbitrary custom card attributes are not part of this adapter. Unsupported operations fail explicitly. The native API remains the authoritative source for configuration, library editing, resumes, diagnostics, and signed links.

Lists default to the 500 newest entries; use JSON `offset` and `limit` on list (or GET query parameters, maximum 500 per response) to page through larger libraries.

`drop` releases this adapter’s own warm-up sessions. It reuses the native idle unload path; if another viewer or a native prebuffer is still active, it returns 202 without interrupting them. A durable library record is not deleted. `rem` deletes the registered torrent, but if identical content is added again, previously issued playback credentials may still be valid until their expiry.

### Lampa cards and metadata

The JSON-encoded `data` string sent on `add` preserves the `lampa` boolean and an allowlisted `movie` object for the stock My Torrents screen: title/name/original titles, release/first-air dates, id/IMDb/Kinopoisk id/source/language, safe poster and backdrop paths, numeric runtime/seasons/episodes and ratings. Arbitrary nested fields, unknown image hosts, URL credentials/query strings and caller-provided `TorrServer.Files` are not retained; `TorrServer.Files` is regenerated from actual engine files. The adapter limits submitted card metadata to 32 KiB and sanitized stored cards to 4 KiB. It keeps at most 512 saved and 512 temporary cards, evicting the oldest updated records from the respective table. Saved metadata can survive daemon restart when the daemon has a configured MetaStore; temporary metadata and an in-memory-only store cannot. A compatibility `rem` forgets the associated card. This is auxiliary metadata, not an engine file index or a change to the native API; native deletion can leave bounded auxiliary card history until it is displaced.

### Prebuffer and slow metadata

Stock Lampa polls `preloaded_bytes`, `preload_size`, download speed and peer totals and starts playback when progress reaches 95 percent. It also treats a zero-over-zero ratio as ready, so this adapter must not fabricate 100 percent or an empty successful status just to open the player. A genuine slow swarm can take longer or hit Lampa's approximately 30-second progress timeout; disabling client preloading lets the native streaming reader buffer during playback without misrepresenting progress. HTTP throughput and seek latency depend on the swarm, network and cache. This documentation makes no performance promises.

## Protocol references

Compatibility was designed against the connected Lampa source snapshot (`src/interaction/torserver.js`, `src/interaction/torrent.js`, `src/interaction/player/info.js`, `src/components/mytorrents.js`, `src/utils/reguest.js`, `src/services/torrserver.js`, `src/interaction/speedtest.js`) and the [TorrServer upstream API at commit 68194ea](https://github.com/YouROK/TorrServer/tree/68194eaec150a87abbae8df495d25498d5b8be27/server/web/api). In particular:

- [Viewed API](https://github.com/YouROK/TorrServer/blob/68194eaec150a87abbae8df495d25498d5b8be27/server/web/api/viewed.go) uses one-based `file_index` and fractional seconds `timecode`, returning `[{hash,file_index,timecode}]`; a completed-file mark is not equivalent to a positive playback timestamp.
- [Cache model](https://github.com/YouROK/TorrServer/blob/68194eaec150a87abbae8df495d25498d5b8be27/server/torr/storage/state/state.go) contains capitalized `Readers` (piece positions) and `Pieces` (per-piece completion); Lampa checks those fields to draw its buffer indicator. False completed pieces must never be generated to mimic upstream.
- [Upstream stream API](https://github.com/YouROK/TorrServer/blob/68194eaec150a87abbae8df495d25498d5b8be27/server/web/api/stream.go) demonstrates the separate play/stat/preload flags and the upstream special case for unauthenticated playback of existing torrents. Seedpipe retains its own stricter authorization boundary.
