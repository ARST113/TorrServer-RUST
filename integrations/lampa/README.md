# Seedpipe for Lampa

`seedpipe.js` is a [Lampa](https://github.com/yumata/lampa) plugin that plays
torrents from Lampa's search results through a seedpipe server, using
seedpipe's own `/api/v1`. Setup and behaviour are in
[docs/lampa.md](../../docs/lampa.md); seedpipe serves this file at
`/seedpipe.js` (cargo feature `lampa`, on by default, and in the TV app).

For Android playback on loopback, the plugin checks `HEAD /seedpipe.js`
without a token. If the service is down, Lampa's `AndroidJS.openBrowser`
sends `ACTION_VIEW` for `seedpipe://start`. The TV app's `WakeActivity`
starts the service, as `seedpipe://connect` does, and returns to Lampa. The
plugin waits for the server before sending the torrent over the usual API.

Without a token (or when the server refuses it) the plugin sends
`POST /api/v1/access/ask`, shows the returned number and polls
`POST /api/v1/access/claim` until the request is allowed in Seedpipe, then
keeps the token. On loopback in the Android app it also opens
`seedpipe://connect`, whose `ConnectActivity` shows the question over Lampa.
Lampa pauses its page while covered, so the plugin asks first and opens second.
A server without these routes (404) is used as before, with the typed token.

It is plain ES5 with the jQuery Lampa provides, so it runs on the old browser
engines in TVs: edit it here and rebuild, and the server serves the new
version. The build embeds it gzipped and replaces `'@SEEDPIPE_VERSION@'` with
the server's version, so that placeholder must appear exactly once.

What it hooks in Lampa: `Lampa.Torrent.start`, `.opened` and `.back` (search
results), the `torrent` listener's long-press menu, `Lampa.Component` and
`Lampa.Menu` (the library, as Lampa's Torrents page or its own Seedpipe page),
`Lampa.SettingsApi` (its settings), `Lampa.Loading` (buffer progress),
`Lampa.Player.play` and `.playlist` (with `torrent_hash`, so the player chosen
for torrents is used), Lampa's `torrent_server_other` setting (the stream's
origin, written before each playback when empty or last written by the plugin,
which `seedpipe_server_other` remembers: with `torrent_hash`, Lampa then counts
the video as a torrent and plays no advert), `Lampa.Timeline` (progress, kept in step with
seedpipe's resume marks) and `Lampa.Plugins` (keeps a loopback plugin address
on `http`).
