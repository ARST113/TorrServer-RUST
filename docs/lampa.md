# Lampa plugin

**English** · [Русский](lampa.ru.md)

[Lampa](https://github.com/yumata/lampa) is a media catalog app (web, Android, Tizen, webOS) that finds torrents through Jackett or Prowlarr. The Seedpipe plugin for it, [`integrations/lampa/seedpipe.js`](../integrations/lampa/seedpipe.js), plays those torrents through seedpipe instead of Lampa's own torrent playback. seedpipe serves it at `/seedpipe.js`: release builds and the TV app include it (cargo feature `lampa`, on by default; about 28 KiB gzipped).

The plugin follows Lampa’s interface language. It includes English, Russian, Ukrainian, Belarusian, French and Simplified Chinese. The languages you can select depend on your Lampa build.

## Setup

You enter one address in Lampa, once. You do not type the token: the first time you select a torrent, Lampa asks Seedpipe for access and shows a two-digit number. Select **Allow** where Seedpipe shows the same number, and the torrent opens. Pick the case that fits:

**Lampa on the same Android TV as the Seedpipe TV app.**

1. Open Seedpipe once. In Lampa, open **Settings > Extensions > Add plugin** and enter `http://127.0.0.1:7373/seedpipe.js` (the **Phone** screen in Seedpipe shows the exact address).
2. Select a torrent in Lampa. Seedpipe's question opens over Lampa: press **OK** on **Allow**, and Lampa goes on.

Nothing has to be turned on first: allowing turns on **Web apps**.

If Seedpipe stops, selecting a torrent in the Android Lampa app starts the engine and continues in Lampa. This works with a loopback address and a Lampa version that supports opening external apps. Press **Back** to cancel while waiting. The plugin must already be loaded or cached. After an update or clearing Lampa's cache, open Seedpipe once before starting Lampa so it can load the latest plugin.

**Lampa on another device (a Tizen or webOS TV, a phone, a browser) and the Seedpipe TV app on an Android TV box on the LAN.**

1. In Lampa, add the plugin at the address the TV app's **Phone** screen shows for another device: `http://<tv-ip>:7373/seedpipe.js`.
2. Select a torrent in Lampa. Then open Seedpipe on the TV box, or its web console on a phone, and select **Allow**.

This also turns on **Web apps** and **Control from network**: any device on the network that has the token can then manage Seedpipe. The token travels unencrypted, so allow it only on a network you trust.

**Lampa against `seedpipe serve` on a computer or NAS.**

1. Start the daemon with a token and `--cors-origin '*'` (or Lampa's own origin). When Lampa runs on another device, also pass `--lan-control` and listen on the LAN:

   ```bash
   SEEDPIPE_TOKEN=XXXX-XXXX seedpipe serve --web-ui --listen 0.0.0.0:7373 --lan-control --cors-origin '*'
   ```

   When Lampa runs in a browser on the same machine, the default `--listen 127.0.0.1:7373` is enough and `--lan-control` is not needed.
2. In Lampa, add the plugin `http://<seedpipe-address>/seedpipe.js`, for example `http://192.168.1.50:7373/seedpipe.js`.
3. Select a torrent in Lampa, then select **Allow** in the web console, or run `seedpipe access` to list the requests and `seedpipe access NUMBER` to allow one.

**Settings > Seedpipe > Connect** in Lampa does the same without a torrent. A request waits five minutes; after a refusal the same device waits 30 seconds before it can ask again. **Server address** can stay empty: the plugin then uses the address it was loaded from. The token field fills itself in; you can still type a token there. After **New sign-in code** on the TV, Lampa asks once more.

If you already connected with a typed token, nothing changes: it keeps working. To use another Seedpipe server, do not add the plugin a second time, because Lampa runs only the first one it loads. Set **Server address** to the other server, clear the token and select **Connect**.

The TV app's HTTPS address (**Network access**) takes no access requests: there, enter the management token by hand. The **Phone** screen shows it with **Web apps** or **Control from network** on.

If Jackett or Prowlarr runs on the seedpipe host or the LAN, start `serve` with `--fetch-private`: otherwise the server fetches `.torrent` links only from public addresses. The TV app has no such setting, so its fetches reach public indexers only; magnet links work either way.

Open Lampa over `http`: a page on `https` cannot call a plain-HTTP server on the LAN (browsers allow it only for `127.0.0.1`), and on such a page Lampa checks plugins over `https`, so the plugin keeps loopback addresses on `http` for it (an `https` page may call `127.0.0.1` over plain HTTP).

When **Connect** fails, the plugin says why: seedpipe is not running (nothing answers at the address after 6 seconds of retries: open the TV app or start `seedpipe serve`; if the TV closes Seedpipe in the background (TCL), turn on [Keep running in the background](android-tv.md#keep-running-in-the-background)), it is running but does not let this page use it (turn on **Web apps** or check `--cors-origin`), it cannot be reached for a reason the browser does not tell (check the address, and that Lampa is opened over `http`), the server rejected the token (select **Connect** under **Settings > Seedpipe** and allow again), access was refused or not allowed in time, or seedpipe answers only its own device (pass `--lan-control`).

## Use

Selecting a torrent in Lampa's search results then plays it through seedpipe: magnets, info hashes and indexer `.torrent` links (fetched by the server) are added with the card's title and poster, the videos are listed in episode order, the buffer fills with peers, speed and time left on Lampa's loading screen, and Lampa's player (or the external player chosen for torrents) gets a signed stream URL, the episode playlist and the subtitles. **Buffer before playing** under **Settings > Seedpipe** sets how much is buffered first: **Auto** (the default) waits just long enough for your connection, a few seconds when it is fast and longer when it is slow, and the loading screen shows its choice ("Auto: 12 s", or "Auto: measuring" while seedpipe reads the file's bitrate); **Off** starts at once but may pause early; or a fixed 5 to 60 seconds. Lampa's progress is sent to seedpipe's resume marks and seedpipe's marks show in Lampa.

Lampa plays no advert before a torrent, but it counts a video as one only when it comes from a torrent server it knows. In Lampa builds from 22 December 2026 on, the plugin enters seedpipe's address under **Settings > TorrServer > Other torrent server** before each playback, so seedpipe's videos play without the advert, as TorrServe's do. If the address changes (another IP, or the TV app on another port), the plugin updates the setting. An address you typed there yourself is kept: then videos count as torrents only if that address is seedpipe's. Older Lampa builds ignore the setting. Lampa also shows no adverts with CUB Premium.

**Open search results in Seedpipe** off keeps Lampa's own playback, with **Play with Seedpipe** in a torrent's long-press menu. Lampa's **Torrents** page lists seedpipe's torrents as posters, what you are watching first (it opens on that file); a long press opens the movie's card or removes the torrent. With **Show in My torrents** off, Lampa's own page comes back and seedpipe's gets its own **Seedpipe** menu entry just before it.

With **Keep torrents in Seedpipe** off, a torrent you pick in Lampa plays without being saved: you still choose the file, but the torrent does not appear on the **Torrents** page or under **Continue watching**, it is gone after Seedpipe restarts, and Seedpipe removes it 5 minutes after nothing streams or prepares it. Lampa keeps its own watch marks either way. Adding a torrent to **My torrents** from its long-press menu (with **Show in My torrents** on) still keeps it, as does picking it again with the setting on. The web console and the TV app show such a torrent marked **Temporary · removed when idle**, with **Keep** to save it.

Posters from TMDB still show where TMDB is blocked: the web console and the TV app then load them from the mirror `imagetmdb.com`, and seedpipe's page in Lampa follows Lampa's own **TMDB** proxy setting.

Torrents added from Lampa keep a link to the card's page in that Lampa (its address with `?card=ID&media=movie&source=SOURCE`, or `media=tv` for a series, where SOURCE is the card's catalog source such as `tmdb` or `cub`; for TMDB and CUB cards, the TMDB page where Lampa has no web address, as in an app) as their description link, shown by the console and the TV app, which is also how a poster finds its card again.

### Continue from another release

After watching part of a single-file movie through the Lampa plugin, pick another release from the same Lampa card. Long-press its file and choose **Continue from another release**. Confirm that it is the same cut. A known duration difference greater than 30 seconds stops the transfer. Seedpipe estimates a byte offset for warming and sends the playback time separately to Lampa. This requires a player that reports and honors timeline positions. The plugin keeps positions for up to 100 movie cards in local Lampa storage.

### Inspect a file before playback

Long-press a selected video file and choose **Media details**. Seedpipe shows embedded video, audio and subtitle tracks from Matroska/WebM headers when present, including declared languages and HDR transfer characteristics. The plugin briefly warms the file header if needed and lists matching external subtitles separately. Other containers can still show their available container information and external subtitles.

### Prepare a selected file

Long-press a release in Lampa and choose **Prepare for playback**, then select a file. You can also long-press a file in Seedpipe's file list. Seedpipe warms the normal playback buffer from the file's saved position or its start (Auto's when **Buffer before playing** is Off). The file stays in the list and shows preparation progress. Press OK to watch it. The prepared bytes use the existing RAM cache, and the background request expires automatically.
