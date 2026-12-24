# Native TorrServer compatibility

This optional compatibility surface makes the existing Seedpipe engine available to TorrServer clients under `/torrserver`. It is not a second BitTorrent implementation or an HTTP-to-HTTP proxy. The old Seedpipe `/api/v1` API, signed playback links, web console and `seedpipe.js` plugin remain separate, unchanged entry points.

## Setup

1. Keep the existing daemon configuration and authentication. For remote use configure `SEEDPIPE_TOKEN` and an HTTPS listener with a certificate trusted by your playback devices (see [the user guide](guide.md)).
2. Supply both `SEEDPIPE_TORRSERVER_USER` and `SEEDPIPE_TORRSERVER_PASSWORD` in the daemon's private environment. Choose a separate strong password; do not put it in a URL, repository, public log, or shell history. Remove both variables to disable the compatibility surface.
3. Set the TorrServer address in Lampa to the daemon's HTTPS origin followed by `/torrserver`, for example `https://seedpipe.example.org:7443/torrserver` (no trailing slash). Enable TorrServer authentication and enter the compatibility username and password. Never use public plaintext HTTP for these credentials. Actual loopback is the exception for local use.
4. If Lampa runs from a different web origin, configure that specific origin using Seedpipe's existing `--cors-origin` mechanism. Do not rely on arbitrary origins or reverse-proxy forwarded headers to grant remote management.

The compatibility credential is separate from the native management token. The native token and native signed playback paths still use Seedpipe's existing authorization and expiration rules. The native access restrictions are not disabled by enabling this adapter.

### External players

A compatible player which sends HTTP Basic credentials on its media requests can consume the TorrServer URL directly, including HEAD and Range requests. Stock Lampa's JavaScript request helper explicitly sends Basic on API and prebuffer requests, but its constructed media URL contains a hash and file index, not a credential. Do not assume every external player or browser media element will forward these credentials. Upstream TorrServer intentionally permits certain unauthenticated playback of known torrents; that permissive behavior is **not** a security guarantee of this adapter. A player which cannot authenticate may receive a native signed, expiring file URL from authorized control. For Lampa's stock external-player workflow there is also an opt-in, separate player namespace:

1. Generate a new 256-bit random value (for example with `openssl rand -hex 32`) and provide its 64 lowercase hexadecimal characters as `SEEDPIPE_TORRSERVER_PLAYER_KEY` in the daemon's private environment. Neither the native token nor the Basic password should be reused as this key.
2. In Lampa use `https://seedpipe.example.org:7443/torrserver/p/<key>` (replace `<key>` with the generated value), keep Basic authentication enabled, and enable the **preload** option.
3. A successful authenticated GET preload for a particular hash and file index enables GET/HEAD playback of that exact file without a Basic header in this private namespace for four hours. The key on its own does not authorize playback of other files, `/stat`, `/torrents`, other control routes, or the native API. The grants are in memory, bounded to 1024, and disappear on restart; preload again after expiry. Transport, local-control and explicitly listed browser-origin safeguards continue to apply. An unlisted cross-site HTML media element may be blocked even with a valid media grant; this is intentional.

Keep the entire private URL confidential. Anyone with the key, granted hash and file index can use that file's grant until expiry. Redact URL paths and query strings from reverse-proxy/access logs and diagnostic traces; do not share screenshots containing the private URL. Removing the key disables this namespace. The normal `/torrserver` base remains Basic-authenticated. Test your actual Lampa/platform-player combination before replacing an existing working installation; device-specific support is not established by the HTTP fixture tests alone.

## Compatibility scope

The compatibility surface targets the stock Lampa TorrServer workflow; it is not a claim of full equivalence to Go TorrServer.

| Request relative to `/torrserver` | Contract |
| --- | --- |
| `GET /`, `GET /echo` | Connection checks |
| `POST /settings` action `get` | Read-compatible settings, including actual engine cache size; engine configuration stays native |
| `POST /torrents` actions `add`, `get`, `list`, `rem`, `drop` | Use existing engine library, torrent lookup and handles. `add` supports native valid magnet/HTTP(S) torrent links; `drop` is a playback/prebuffer lifecycle operation, not a request to erase a saved torrent. `rem` is the explicit removal operation. |
| `GET /stream/<filename>?link=<40-hex-hash>&index=1&preload` | Begin or refresh the real prebuffer; compatible fields are derived from actual state |
| `GET /stream/<filename>?link=<40-hex-hash>&index=1&stat` | Report actual prebuffer and torrent statistics |
| `GET`/`HEAD /stream/<filename>?link=<40-hex-hash>&index=1&play` | Use the native media reader and byte-range machinery |
| `GET`/`HEAD /download/<size>` | Synthetic transfer for the client speed test; this measures HTTP transfer, **not** torrent swarm performance |
| `/gst/echo` | GStreamer is not part of this adapter |

Lampa's action POSTs send JSON text, including from code paths with form-style content types. Files on this surface retain TorrServer's one-based IDs, even if a padding entry is excluded; native `/api/v1` file indices remain zero-based. The display filename is not a local filesystem path. Invalid indices, missing torrents, unsupported actions, untrusted requests and failed metadata retrieval must remain errors, not successful empty responses.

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
