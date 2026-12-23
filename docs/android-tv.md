# Android TV

**English** · [Русский](android-tv.ru.md)

The Seedpipe TV app runs the Seedpipe engine on an Android TV or Google TV device and plays torrents in a player installed on it. It keeps the torrent library in the app's private storage and serves playback on `127.0.0.1:7373`. A phone or browser on the same network can manage the library through the web console, other apps such as [Lampa](lampa.md) can use it through the API, and smart TVs elsewhere in the home can play from it over DLNA.

The app needs Android 8.0 (API 26) or later. Fire OS 6 devices (API 25) are not supported. The app follows the TV’s language and supports English, Russian, Ukrainian, Belarusian, French and Simplified Chinese. It falls back to English for other languages.

To run only the command-line `seedpipe` on an Android device, see [Standalone binary](#standalone-binary).

## Install

1. Install a video player that accepts HTTP video URLs, such as VLC, Just Player or MX Player. Seedpipe has no player of its own; without one it asks you to install one.
2. Download `seedpipe-tv-X.Y.Z.apk` from the [Releases page](https://github.com/lieranderl/seedpipe/releases). The APK carries both `arm64-v8a` and `armeabi-v7a` code, so the same file fits 64-bit and 32-bit devices. `SHA256SUMS` on the same page checks the download (`sha256sum -c SHA256SUMS --ignore-missing`).

   To download about half as much, take the APK for one architecture: `seedpipe-tv-X.Y.Z-armeabi-v7a.apk` (32-bit Android, most TV boxes) or `seedpipe-tv-X.Y.Z-arm64-v8a.apk` (64-bit). It is the same app and uses the same memory. Go by Android, not by the processor: many boxes run a 32-bit Android on a 64-bit processor, and there the `arm64-v8a` one does not install. `adb shell getprop ro.product.cpu.abilist` lists what the device takes; if unsure, take `seedpipe-tv-X.Y.Z.apk`. All three install over each other and keep the library.
3. Allow the app that installs it (the file manager) to install unknown apps. The setting is in the TV's security or app settings; its name and place differ between devices and Android versions. Installing over ADB needs no such setting.
4. Install the APK, either way:
   - **File manager or USB.** Copy the APK to a USB stick or to the TV's storage, open it in a file manager on the TV and confirm the install.
   - **ADB over the network.** Turn on the TV's developer options and network (ADB) debugging, then from a computer on the same network:

     ```bash
     adb connect <tv-ip>:5555
     adb install seedpipe-tv-X.Y.Z.apk
     ```

     The TV asks once to allow the computer's debugging key.

A file named `seedpipe-tv-X.Y.Z-debug-signed.apk` comes from a pre-release built without the release key: it installs, but it cannot update a release-signed install, and the next release cannot update it (see [Updating and uninstalling](#updating-and-uninstalling)).

### Phones and tablets

The same APK installs on an Android phone or tablet (Android 8.0 or later) in the same way, and Seedpipe appears among the device's apps. It shows the TV screens, scaled to fit, full screen and in landscape; a phone turns either way up but not upright, and a tablet on Android 16 or later also turns upright, as Android lets every app do on large screens. Tap where the TV uses OK, and touch and hold where it holds OK.

### Yandex stations

Yandex stations with a screen (YaOS) do not install apps that ask for permission to install other apps, which the in-app updater needs. Each release therefore also carries `seedpipe-tv-X.Y.Z-yaos.apk`: the same app without that permission. Install it through Я.Диалоги (Yandex Dialogs). **Check for updates** and the daily check then tell of a newer release but download nothing: they name the `seedpipe-tv-X.Y.Z-yaos.apk` to install the same way. Both APKs are signed with the release key, so each `-yaos` release installs over the last, and the plain APK and the `-yaos` one install over each other, keeping the library and settings. A copy signed with another key (your own build or one someone built for you) must be uninstalled once before the first release APK, which deletes its library.

## First run

Opening the app starts the engine as an Android foreground service. If another app holds port `7373`, it uses the first free port from `7374` to `7380` and keeps it on later starts; the **Phone** screen shows the address in use.

### Adding torrents

**Add** takes a magnet link or info hash, or opens a `.torrent` file through the system document picker where the TV has one. Other apps can hand Seedpipe a `magnet:` link or a `.torrent` file (Open with Seedpipe); it names the torrent and asks before adding it, since any app or web page can send one. **Add** adds it to the library; **Play** adds it and starts playing at once, from the file the torrent's main button would choose, as catalog apps such as NUM expect. Torrents can also be added from a phone through the web console (see [Phone and web console](#phone-and-web-console)).

A torrent added on the TV goes in without a category, under **Uncategorized**; set one later with **Edit** on its detail screen. To be asked each time instead, turn on **Settings > Library > Ask for a category**.

**Search** filters the library by title, original title, torrent name or info hash. Case, accents and separators are ignored and every word must match, so "the matrix" finds `The.Matrix.1999`. It has **Speak** when the TV has voice input, and a remote's search key opens it by voice where the TV passes that key to apps (many TVs keep the microphone button for the Assistant). Seedpipe does not show up in the TV's own or the Assistant's search.

A torrent's detail screen has **Edit** for its category and display title; Back or **Cancel** in either editor returns to the Edit list. The poster and original title are set from the web console. Posters are kept on disk as small thumbnails (up to 8 MiB, least recently used first out, in the app's cache, which Android may clear), so they show without the network after a restart; a torrent changing state (Ready, Asleep, Slow) updates its card in place.

**Remove all**, below the last row on Home, removes every torrent shown there at once, after asking: the whole library, or on a category tab or with a search only the ones shown. The number on the button says how many. To remove a single torrent, use **Remove** on its detail screen.

A torrent added from [Lampa](lampa.md) with **Keep torrents in Seedpipe** off is temporary: Home's line above the rows and its detail screen say **Temporary · removed when idle**. It is not saved in the library, saves no positions, and is removed 5 minutes after nothing plays from it. **Keep** on its detail screen saves it as an ordinary torrent and the marker goes, as **Keep** does in the web console.

### Playing

Select a video with the remote and choose an installed player that accepts HTTP video URLs. Pick **Always** to make it the default or **Just once**; **Cancel** or Back drops the buffered video at once instead of holding it until its lease lapses. Change the default later under **Settings > Playback > Video player** (**Ask every time** clears it). Android TV's placeholder package `com.android.tv.frameworkpackagestubs` is not offered as a player.

Before opening the player the app buffers just long enough for your connection: by default (**Auto**) a few seconds when the download is faster than the video and up to 30 when it is slower, and the buffering screen shows Auto's choice (`Auto: 12 s`, or `Auto: measuring` while it reads the file). Change this under **Settings > Playback > Buffer before play**: **Auto**, **Off** (opens the player at once, may pause early) or a fixed 5 to 60 seconds. **Prepare for playback** uses Auto when the setting is Off. This setting applies to playback started with the remote; the web console's own buffer setting applies to links it hands out. Playback links stay valid for 4 hours.

While a video buffers, and on a torrent's detail screen, the app shows live stream statistics: download rate, the rate the video needs, seconds buffered ahead, connected peers and seeders, peers sending to you, known peers and dials in flight, how many connection attempts failed and the most common reason, bytes downloaded and overall health.

### Resume and episodes

Players that report where they stopped (MX Player, Just Player, Vimu) save a resume time per file. The detail screen's main button then reads like `Resume E02 · 30:04`, and selecting a file that stopped part-way offers **Resume from**, **Play from the start** and **Forget where it stopped**. VLC opens in its own task and reports no position, so for MKV/WebM and MP4/MOV files the time is estimated from the byte offset and the container's duration (`Resume E02 · ~30:04`); VLC then starts 10 seconds before it, and the buffer starts there too.

A pack lists its files in episode order (`S01E02` before `S01E10`, Season 1 before Season 2), and once a file is watched to the end the main button reads like `Play next · E04`. With nothing watched it starts the first episode, or the film rather than its sample or extras. When a player reports reaching the end or stopping in the credits (the last minute or 5%; under 10 minutes, the last tenth), or VLC's stream ends, an **Up next** prompt offers the next episode. With more than one file, **Play all** starts where the main button would and plays the files one after another. Vimu and MX Player get the whole list, as Lampa sends it, and switch episodes themselves; VLC, Just Player and others take one file at a time, so the app starts the next as each one plays to the end, and stopping part-way ends it. Files watched to the end show `Watched` and are not offered for resume; they stay watched when you go back to an earlier scene, until **Forget where it stopped** or **Mark as unwatched**. Sidecar subtitles go to the player: MX Player and Just Player list them all (up to 8), VLC gets one (the TV's language, else the one named like the video, else the first).

Home opens with a **Continue watching** row, newest first. Select a card to resume at once; hold OK or press Menu (as the row's hint says) for **Play from the start**, **Open details** and **Forget where it stopped**. The same files appear in the TV home screen's **Watch Next** row, where a card resumes the file in Seedpipe.

### Closing and stopping

The engine keeps running after Back closes the app, so phones can still reach the console. **Settings > Phone and service > Stop Seedpipe** stops it and closes the app; opening Seedpipe starts it again. While it runs, Android restarts the service if it has to kill it. When Android runs low on memory, the engine gives back the part of the video cache no stream is about to read (Android 14 and later no longer tell apps, so there the app checks free memory itself, only while a video plays from the TV's own player).

## File actions

Open a torrent and hold **OK** on a file, or press the remote's **Menu** key while that file is focused.

- **Media details** shows the container and available embedded Matroska/WebM tracks, including declared languages and HDR transfer characteristics. Matching external subtitles are listed separately.
- **Prepare for playback** warms the file at its saved position or from the start. Close the status and press **OK** when ready to watch. Prepared bytes stay in the RAM cache subject to the normal cache limits.
- **Continue from another release** is available for a release with a single playable file outside the series category. Choose the saved position from the previous release, then confirm that both are the same cut. A known duration difference greater than 30 seconds stops the transfer. The app estimates a byte offset for warming and tells the player to seek to the selected playback time.

## Phone and web console

The app's **Phone** button shows the console's network address, a one-time pairing code such as `XXXX-XXXX`, and a QR code with both. Scan the code with a phone on the same network to open the console already signed in, or open the address in any browser there and type the code under **Or a pairing code**. A code signs in one browser, within five minutes; **New code** makes another. The browser then stays signed in until it has not used the console for 90 days, so a bookmark is enough; if the device's IP address changes, sign in again (reserve the address in your router to avoid that). **New sign-in code** in [Settings](#settings) signs every browser out. Changes made in the browser appear on the TV within about 5 seconds.

The **Phone** screen also shows the [Lampa plugin](lampa.md) addresses: **Lampa plugin on this device**, and, while other devices can reach the TV, **Lampa plugin on another device**.

On Android 17 and later, Android asks at launch to allow Seedpipe **Nearby devices** (local network access). Allow it: without it no phone or other device on the network reaches the console, the API, DLNA or LSD, and peers on the LAN are unreachable; playback on the TV and peers on the internet still work. If you declined, allow it in Android's **Settings > Apps > Seedpipe > Permissions**.

The console uses plain HTTP, so use it only on a network you trust. To guard against DNS rebinding, it accepts only requests addressed to an IP literal, so over a VPN such as Tailscale use the shown address with the TV's VPN IP (`<tv-ip>`) rather than its DNS name. Rejected sign-ins are limited to about one per second.

The management token (also of the form `XXXX-XXXX`) is the API credential. The **Phone** screen shows it only with **Control from network** or **Web apps** on (see [Settings](#settings)). Unless **Control from network** is on, the REST API under `/api/v1`, and the token on playback routes, are accepted only from the TV itself, with two exceptions: `GET /metrics` with `Authorization: Bearer <token>`, so a Prometheus server on the LAN can scrape it, and an app asking for access, which needs no token and gets nothing until you select **Allow**.

## Settings

**Settings** (the gear button on Home) has five sections.

**Playback.** **Video player** and **Buffer before play**, as described in [Playing](#playing). They apply at once.

**Library.** **Ask for a category** (off by default) asks what a torrent is after you add it on the TV. It applies at once.

**Streaming engine.** The same engine settings as the web console: **Memory cache for video**, **Grow the cache while downloading**, **Peers per torrent**, **BitTorrent port**, **Stall timeout**, **DHT peer discovery**, **Public trackers**, **UPnP port mapping**, **NAT-PMP and PCP port mapping**, **Download limit** and **Upload limit**. The TV profile's default cache is 32 MiB. **Grow the cache while downloading** (on by default, the setting `cache_burst_mib`) lets it grow up to 128 MiB while a video downloads at full speed, so slower peers can help, and while a video plays with the peers sending faster than it plays, to keep about 20 s of it ahead; the app allows that only on a TV with at least 2 GiB of RAM that Android does not call low-RAM, only while more than 1 GiB is free above Android's low-memory threshold, and gives the memory back at once when Android asks for some, then waits a minute before growing again. When the BitTorrent port could not be bound, its row reads **Running on** the free port used instead, with the reason below it, or **Not listening** when no port could be bound ([outbound-only mode](guide.md#outbound-only-mode)). Changes apply with **Save and restart**, which restarts the engine in place and interrupts playback for a few seconds; it does nothing when no setting changed (a port that just failed to bind does not count), and asks first while a video plays on the TV or another device. **Reset to defaults** clears the edits back to the defaults, to be saved the same way. The download and upload limits (Off, or a fixed rate) are the exception: one is saved and applied as soon as you choose it, with no restart.

**Phone and service.** Each of the first four switches asks first and restarts the engine, which interrupts playback for a few seconds; unsaved edits to the engine settings stay unsaved.

- **Web console** (on by default) serves the phone and browser console. Off, the **Phone** screen says so and shows no QR code; the API and playback keep working.
- **Control from network** (off by default) accepts the REST API from the LAN with the token in a header, as in `seedpipe ls --server http://<tv-ip>:7373 --token XXXX-XXXX --allow-http`; the **Phone** screen then shows the API address and the token. The token crosses the network in cleartext, so turn it on only on a network you trust.
- **Web apps** (off by default) lets web pages of any origin, such as Lampa on the TV or (with **Control from network**) on another device, call the API and read its answers. They still need the token, which they get when you allow them: an app such as Lampa asks, Seedpipe shows its name and a two-digit number over it or on Home, and **Allow** hands the token over and turns this setting on (for an app on another device, **Control from network** too). Any app on this TV can start a stopped engine, whether this setting is on or off, as the [Lampa plugin](lampa.md) does when you select a torrent; it still needs the token to manage Seedpipe.
- **DLNA for smart TVs** (off by default); see [DLNA for smart TVs](#dlna-for-smart-tvs).
- **Network access** sets up HTTPS and the web origins allowed to use it; see [Network access](#network-access). It applies without a restart.
- **Start with the device** (on by default); see [Start with the device](#start-with-the-device).
- **Keep running in the background** (off by default); see [Keep running in the background](#keep-running-in-the-background).
- **New sign-in code** replaces the management token and restarts the engine, which signs out every phone and browser; they must scan the new code or type it.
- **Stop Seedpipe** stops the engine and the phone console and closes the app.

With **Web console**, **Control from network** and **DLNA for smart TVs** all off and no HTTPS under **Network access**, the app listens on `127.0.0.1` only, so nothing on the network (`/metrics` included) can reach it.

**About.** **Version** (include it when you report a problem), **Check for updates** and **Check automatically** (see [Updating and uninstalling](#updating-and-uninstalling)), **Recent stops** (since when the app runs, and when and why Android says it last stopped: low memory, a crash, an update, which Android 11 and later record; then the engine's warnings and the app's notes from this run and the previous one, which says whether that run stopped cleanly; photograph it for a problem report), **Open-source licenses** (Seedpipe's license and the third-party notices), **Privacy** (what stays on the TV and what others can see; see also [PRIVACY.md](../PRIVACY.md)) and **Donate** (a QR code that opens the [ways to support the project](../README.md#support-the-project) on your phone).

The TV app has no setting for fetching `.torrent` links from private addresses: it fetches them only from public addresses, so a Jackett or Prowlarr on the LAN cannot serve it `.torrent` links; magnet links work either way (see `--fetch-private` in the [guide](guide.md#configuration-and-lifecycle)).

## Network access

A web app on an `https://` page, such as [Moviestracker](https://moviestracker.net), can reach Seedpipe on the TV only over HTTPS with a certificate the browser trusts. **Settings > Phone and service > Network access** adds that HTTPS listener next to the plain HTTP one, which the TV's own player keeps using.

1. Get a certificate for a name that leads to the TV, as PEM files: the chain (server certificate first) and its unencrypted private key. On Tailscale with HTTPS certificates on, `tailscale cert <name>.<tailnet>.ts.net` makes one for the machine it runs on. The key may be RSA, ECDSA P-256 or P-384, or Ed25519.
2. In **Network access**, import the chain and key, then select **Save network settings**. If the leaf certificate has one DNS name without a wildcard, Seedpipe uses it and starts HTTPS on port 7374 by default. Use **Advanced settings** to enter a hostname for a certificate with multiple DNS names, a wildcard, or an IP address, or to choose a different port.
3. With **Web console** enabled, open the **Server URL** with `/ui/settings` appended from a browser. In **Network access**, you can replace the chain and key, change the HTTPS port, or set **Allowed web origins**. The allowed origins list starts empty. For a web app such as Moviestracker, add its exact origin, such as `https://moviestracker.net`, one per line. Use the **Server URL** and **Show management token** from the TV dialog to connect the web app.

The certificate, key and hostname are checked and a new port is opened before anything is replaced, so a mistake leaves the working listener as it was. To renew, import the new pair; open streams go on. Seedpipe does not renew certificates itself.

Over HTTPS the API needs the token whether or not **Control from network** is on, and the console answers under the certificate's name. The same settings are in the console under **Security & access**, opened over HTTPS or on the TV itself: over plain HTTP from another device the console shows the state but takes no private key. The private key stays in the app's private storage and is never sent back.

For `seedpipe serve`, use `--https-listen`, `--tls-cert`, `--tls-key` and `--cors-origin` instead ([TLS and token auth](guide.md#tls-and-token-auth)).

## DLNA for smart TVs

**Settings > Phone and service > DLNA for smart TVs** (off by default) makes the device a DLNA media server: a smart TV elsewhere in the home (Samsung, LG, Sony), Kodi or VLC on the same network lists **seedpipe on \<name\>** (the device name from the TV's settings, or its model) and can browse and play the library and see **Continue watching** (what you are in the middle of), read-only and without the token. The guide's [DLNA for smart TVs](guide.md#dlna-for-smart-tvs) describes what the other TV sees, how to find the server on it, and what to check when it does not appear.

It shows every torrent's titles and file names to every device on the network, so turn it on only on a network you trust. It waits for the device to get an IPv4 address on Wi-Fi or Ethernet, and follows the address when the device moves to another network (within about 30 seconds). A DLNA player on the same device cannot use it (the server does not answer the device's own address); play from Seedpipe directly there.

## Start with the device

**Settings > Phone and service > Start with the device** (on by default) starts Seedpipe when the TV boots, and again after the app is updated, so phones reach the console without opening the app first. It changes nothing until the next boot or app update, and the switch does not restart the engine. Android may still refuse to start it (for example for an app the user force-stopped); opening the app then starts it.

## Keep running in the background

Some TVs close apps that work in the background, even while their service runs: TCL's built-in cleaner (Safety Guard) does, and **Settings > About > Recent stops** then reads **Closed by the TV's cleaner (TCL)** with `tguard-kill` under it. Seedpipe stops while another app, such as Lampa or a player, is on screen, and the TV does not start it again until you open the app.

**Settings > Phone and service > Keep running in the background** explains this and opens the TV's accessibility settings. Select Seedpipe there and switch it on. Android keeps an app running while its accessibility service is on and starts it again if it stops, and such cleaners are reported to leave these apps alone. Android warns that an accessibility service can observe your actions; Seedpipe's asks for no events and cannot read the screen, it only starts the engine. Switch it off in the same place. After **Stop Seedpipe** it does not start the engine until you open the app, and when the TV turns on it follows **Start with the TV**.

This is reported to work on TCL TVs with other apps and is not confirmed on every model. Some TVs have no accessibility settings, and Android 13 and later may first ask you to allow restricted settings for an app installed from a file (the app's page in the TV's settings).

## Updating and uninstalling

**Settings > About > Check for updates** asks GitHub for the newest stable release (release candidates are not offered) and, when it is newer, offers it. **Update** downloads the release's APK for the architecture the installed app runs as (`seedpipe-tv-X.Y.Z-armeabi-v7a.apk` or `-arm64-v8a.apk`; `seedpipe-tv-X.Y.Z.apk` if the release has no such file) to the app's cache, checks it against the release's `SHA256SUMS`, its package name and version, and the installed app's signing key, then hands it to Android's installer. The first time, Android asks you to allow Seedpipe to install unknown apps: the app opens that setting, and the update continues when you come back with Back (on a TV without that screen, Android's installer asks itself). Android then asks you to confirm the install. Seedpipe closes while it installs, so playback stops for a moment; if the engine was running, it starts again after the update, and opening the app starts it too. The library, settings and resume marks stay. Back cancels a download in progress.

**Check automatically** (on by default) is the engine's own [update check](guide.md#update-check), the same one `seedpipe serve` runs: 3 minutes after the engine starts and then once a day, it asks GitHub for the latest stable release's version number, and reads nothing else. It applies at once, and the phone console's **Check for updates** setting is the same switch. When the release is newer than the app:

- The TV shows a notification, once per version. Selecting it opens Seedpipe, which looks up that release's APK on GitHub and offers it. On Android 13 and later, Seedpipe asks to post notifications once, when there is first a release to tell of, never at the first launch; without that permission the offer below still comes.
- When the app is in front with nothing playing, it looks up the release's APK the same way and offers it, once per release, as **Check for updates** would. The check row shows the version available, and the phone console shows a notice.

The offer's **Update** then downloads and installs as above; nothing is downloaded until you select it. Each check tells GitHub the TV's IP address and Seedpipe's version (see [PRIVACY.md](../PRIVACY.md)). Turn **Check automatically** off to stop the daily check and the notification; **Check for updates** still works when you select it.

The `-yaos` APK for [Yandex stations](#yandex-stations) downloads and installs nothing: its check and notification name the release's `seedpipe-tv-X.Y.Z-yaos.apk` for you to install yourself.

An app signed with another key than the release (a `-debug-signed` pre-release or your own build) cannot take a release update: the check finds it, but the update refuses it after the download, as Android would.

Install a newer APK over the old one by hand the same way as the first time (`adb install -r seedpipe-tv-X.Y.Z.apk` over ADB). The library, settings and resume marks stay. Android accepts an update only when the new APK is signed with the same key as the installed one: a release APK cannot replace a build signed with another key (a `-debug-signed` pre-release or your own build), and the other way round. Android then refuses the install; the only way forward is to uninstall first, which deletes the library.

Uninstalling the app, or clearing its storage in Android's app settings, deletes the library, settings and resume marks. The app opts out of Android backup, so they are not restored on reinstall. Downloaded data lives only in the app's private storage.

## Build from source

Build with JDK 17, Android SDK platform `android-37.2` (the newest release of the app's targetSdk 37, as CI uses; `SEEDPIPE_TV_PLATFORM=android-NN` compiles against another, API 37 or later) and Build Tools 37.0.0, the Android NDK (r30, `30.0.16248370`, as CI pins), and the Rust Android targets. Set `JAVA_HOME`, `ANDROID_HOME` and `ANDROID_NDK_HOME` for those installations.

```bash
rustup target add armv7-linux-androideabi aarch64-linux-android
android/tv/build.sh
adb install -r target/android-tv/seedpipe-tv.apk
```

The build includes both ARM ABIs by default. Set `SEEDPIPE_TV_ABIS=armeabi-v7a` (or `arm64-v8a`) for a smaller APK with one under the same name, or run `android/tv/build.sh --abi=armeabi-v7a` to get it as `target/android-tv/seedpipe-tv-armeabi-v7a.apk`, as releases do. The script signs with a local development key kept at `~/.android/seedpipe-tv-debug.keystore`, outside `target/`, so `cargo clean` does not change the signature. Such a build cannot update a release install, nor a release update it (see [Updating and uninstalling](#updating-and-uninstalling)); to sign with your own key, set `SEEDPIPE_TV_KEYSTORE` (and `SEEDPIPE_TV_KEYSTORE_PASS`, `SEEDPIPE_TV_KEY_ALIAS`, `SEEDPIPE_TV_KEY_PASS`). `android/tv/build.sh --yaos` builds the APK for [Yandex stations](#yandex-stations), `target/android-tv/seedpipe-tv-yaos.apk`, without the permission to install updates. The versionCode comes from the workspace version, so each release installs over the last; see [Releasing](release.md).

## Standalone binary

The command-line `seedpipe` also runs on Android without the app, for example over ADB. Check the device's userspace ABI with `adb shell getprop ro.product.cpu.abilist`, then download `seedpipe-X.Y.Z-android-armeabi-v7a.tar.gz` (for `armeabi-v7a`) or `seedpipe-X.Y.Z-android-arm64-v8a.tar.gz` (for `arm64-v8a`) from the [Releases page](https://github.com/lieranderl/seedpipe/releases). Each holds the binary in a `seedpipe-X.Y.Z-android-ABI/` directory. The binaries are built for API level 26 (Android 8.0) and later.

To build one instead, install the Android NDK and use the Rust target `armv7-linux-androideabi` for `armeabi-v7a` or `aarch64-linux-android` for `arm64-v8a`:

```bash
export ANDROID_NDK_HOME=/path/to/android-ndk
ANDROID_TARGET=armv7-linux-androideabi
rustup target add "$ANDROID_TARGET"
bash .github/scripts/build-android.sh "$ANDROID_TARGET"
```

The binary is then at `target/$ANDROID_TARGET/release/seedpipe`. With the device connected over ADB, copy the binary (from the release archive's directory or the build) over and start it:

```bash
adb push path/to/seedpipe /data/local/tmp/seedpipe
adb shell chmod 700 /data/local/tmp/seedpipe
adb shell /data/local/tmp/seedpipe serve --profile tv --listen 127.0.0.1:7373 \
  --state-dir /data/local/tmp/seedpipe-state
```

The example uses port `7373`, the TV app's default, so stop the TV app first if it is installed on the same device. To reach this loopback listener from the computer, run `adb forward tcp:7374 tcp:7373` in a second terminal (local port 7374, so it does not clash with a Seedpipe running on the computer), then point the local Seedpipe CLI at `http://127.0.0.1:7374` with `--server`.
