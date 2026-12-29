> Legacy Python bridge. The preferred implementation is the native Rust API described in [docs/torrserver.md](../docs/torrserver.md). The optional [Lampa Basic media-link bridge](lampa-simple-basic.js) is client-side JavaScript, not a Python/runtime proxy or another login.

# TorrServer compatibility shim

`torrserver-shim.py` exposes the subset of the TorrServer API that Lampa's
built-in TorrServer client and the `Каталог TorrServer` plugin use, backed by
seedpipe's own API:

- `POST /torrents` — `list`, `get`, `add`, `rem`, `drop`
- `POST /settings` — defaults expected by Lampa (`CacheSize`, ...)
- `POST /cache` — torrent counters
- `GET /stream/<name>?link=<hash>&index=<n>&play` — Range stream mapped to
  seedpipe `/stream/<hash>/<n-1>`
- `GET /echo` — `Seedpipe`

Environment:

```
SEEDPIPE_UPSTREAM=http://127.0.0.1:7373
SEEDPIPE_TOKEN=...
SHIM_LISTEN=127.0.0.1:7380
```

Run:

```
python3 compat/torrserver-shim.py
```

It is a bridge, not a reimplementation: search (`/search/`,
`/torznab/search/`) returns an empty list because seedpipe has no torrent
catalog search. Library, add-by-magnet, file list, playback, seeking and
resume work through Lampa's normal TorrServer client.
