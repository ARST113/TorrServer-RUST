# Install

**English** · [Русский](install.ru.md)

Every way to install seedpipe. The short version is in the [README](../README.md#install); after installing, go on to the [Quick start](../README.md#quick-start).

| You have | Use |
|---|---|
| macOS or Linux with Homebrew | [Homebrew](#homebrew-macos-and-linux) |
| Windows | [Scoop](#scoop-windows), or the [Windows archive](#windows-archive) |
| A server or NAS | [Docker](#docker), or a [release archive](#release-archives) |
| An Android TV or TV box | [Android TV](#android-tv) |
| Termux or adb on Android | [Android command line](#android-command-line-termux-adb) |
| A desktop browser that should play MKV | [Desktop browser playback with HLS](#desktop-browser-playback-with-hls) |
| Another platform, or optional features | [From source](#from-source) and [Build features](#build-features) |

## Homebrew (macOS and Linux)

```bash
brew install lieranderl/seedpipe/seedpipe
brew upgrade seedpipe             # later, to update
```

The formula covers macOS (universal) and Linux on x86_64 and aarch64.
`brew services start seedpipe` runs the daemon in the background with no
options: the API only, for this computer only, without the web console (set
`"web_ui": true` in the [config file](guide.md#configuration-and-lifecycle)
to add it). `seedpipe service install -- --web-ui` instead runs it with the
options you give; see [Run as a service](#run-as-a-service).

## Scoop (Windows)

```powershell
scoop bucket add seedpipe https://github.com/lieranderl/scoop-seedpipe
scoop install seedpipe
scoop update seedpipe             # later, to update
```

The manifest covers x86_64 and ARM64. To run the daemon in the background on
Windows, use a service wrapper such as NSSM; see
[Run as a service](guide.md#run-as-a-service).

## Desktop browser playback with HLS

The web console plays MP4 and WebM directly. To also play supported MKV files
in a desktop browser, install the HLS package instead of the plain one. It
holds the same daemon, installed as `seedpipe-hls`, plus the
`seedpipe-hls-worker` that remuxes MKV for the browser, and it installs
GStreamer for the worker. You do not need the plain `seedpipe` package as well.

`seedpipe-hls` uses the same configuration, state directory and port (7373) as
`seedpipe`, so it opens your existing library. Run one daemon at a time: if
the plain one runs as a service, stop it first (`brew services stop seedpipe`).
The HLS package has no `brew services` entry. To run it in the background,
install it as a service of your user (a launchd agent on macOS, a systemd
user unit on Linux) with the options it needs:

```bash
seedpipe-hls service install -- --web-ui --web-hls
```

1. Install it.

   macOS or Linux, with Homebrew:

   ```bash
   brew install lieranderl/seedpipe/seedpipe-hls
   ```

   Windows, with Scoop (the Extras bucket provides GStreamer; open a new
   terminal after the install):

   ```powershell
   scoop bucket add seedpipe https://github.com/lieranderl/scoop-seedpipe
   scoop bucket add extras
   scoop install seedpipe/seedpipe-hls
   ```

2. Check that the worker finds GStreamer and its plugins. It prints nothing
   and exits 0 when everything is there. The first run after installing or
   upgrading GStreamer scans every plugin: it can take a minute or more and
   print warnings about plugins Seedpipe does not use:

   ```bash
   seedpipe-hls-worker --check
   ```

3. Start the daemon with the web console and HLS:

   ```bash
   seedpipe-hls serve --web-ui --web-hls
   ```

4. Open [http://127.0.0.1:7373/ui](http://127.0.0.1:7373/ui) (sign in with
   the token only if you configured one), open a torrent, pick an MKV file
   and choose **Watch in browser**.

The prebuilt Linux worker requires glibc 2.39 or later.

**Manual install.** Download the `-hls` archive for your platform from the
[latest release](https://github.com/lieranderl/seedpipe/releases/latest).
Keep `seedpipe` and `seedpipe-hls-worker` in the same directory: the daemon
looks for the worker beside itself, then on `PATH`. Install GStreamer with the
base, good, bad and libav plugins, as the
[HLS worker guide](../packaging/hls/README.md) describes for each platform. Then
run steps 2 to 4 from the extracted directory with `./seedpipe-hls-worker` and
`./seedpipe` (`.\seedpipe-hls-worker.exe` and `.\seedpipe.exe` on Windows).

H.264 and HEVC video stay at source quality; HEVC also needs browser and
system decoder support (Safari on a Mac has it). AAC audio passes through, and
AC-3, E-AC-3 and supported DTS are converted to stereo AAC. Embedded SRT and ASS/SSA
subtitles are shown as plain text. The [HLS worker guide](../packaging/hls/README.md)
has the details.

**Web apps.** The same conversion is on the API, so a web app can play MKV
from your daemon as it plays `/stream` links: it reads the file's audio tracks,
starts a session, polls it, and hands the signed manifest URL to hls.js (no
token in the media URLs). `GET /api/v1/status` reports `"hls": true` when it is
on, and `--web-ui` is optional for it. A web app on another origin (such as
`https://app.example`) needs the daemon started with that origin listed:

```bash
seedpipe-hls serve --web-hls --cors-origin https://app.example
```

See [Desktop HLS](http-api.md#desktop-hls) in the HTTP API reference.

## Docker

```bash
export SEEDPIPE_TOKEN="$(openssl rand -hex 16)"; echo "$SEEDPIPE_TOKEN"   # keep it: the console asks for it
docker run -d --name seedpipe --restart unless-stopped \
  -e SEEDPIPE_TOKEN -v seedpipe:/data \
  -p 7373:7373 -p 6881:6881 -p 6881:6881/udp \
  ghcr.io/lieranderl/seedpipe:latest serve --no-upnp --web-ui
```

Then open `http://<host>:7373/ui` and sign in with the token. To stay on one release, use its tag (such as `:1.4.0`) instead of `latest`, and add `--no-update-check` if the console should not say when a newer one is out.

For Docker Compose, copy [`packaging/docker/compose.yaml`](../packaging/docker/compose.yaml) into a directory, put `SEEDPIPE_TOKEN=...` in a `.env` file next to it and run `docker compose up -d`. The image needs a token, because requests from outside the container count as network control. [Docker](guide.md#docker) covers ports, state, upgrades and `make image`.

## Android TV

Download `seedpipe-tv-X.Y.Z.apk` from the latest release and sideload it: copy it to the TV and open it with a file manager, or from a computer on the same network with network debugging on, run `adb connect <tv-ip>` and `adb install -r seedpipe-tv-X.Y.Z.apk`. Later releases install from the app itself (**Settings > About > Check for updates**). A Yandex station takes `seedpipe-tv-X.Y.Z-yaos.apk` instead, installed through Я.Диалоги, and its updates are installed the same way ([Yandex stations](android-tv.md#yandex-stations)). [Android TV](android-tv.md#install) has the details, the app's settings and how to build the APK yourself.

## Android command line (Termux, adb)

The Android archives hold a standalone `seedpipe` for Android's own libc. Pick the archive that matches the device's userspace ABI (`adb shell getprop ro.product.cpu.abilist`) and run it from Termux or from `adb shell`; see [Standalone binary](android-tv.md#standalone-binary).

## Release archives

Prebuilt downloads start with version 0.1.0. Every release on the [Releases page](https://github.com/lieranderl/seedpipe/releases) carries the files below, a `SHA256SUMS` file, and `THIRD-PARTY-LICENSES.txt`. `X.Y.Z` stands for the release's version, such as 1.0.0.

| Platform | Targets | Download |
|---|---|---|
| Linux | x86_64, aarch64, armv7, i686, riscv64 | `seedpipe-X.Y.Z-linux-ARCH.tar.gz`: a static musl binary, no dependencies |
| macOS | Apple silicon and Intel | `seedpipe-X.Y.Z-macos-universal.tar.gz`: a universal binary |
| Windows | x86_64, ARM64 | `seedpipe-X.Y.Z-windows-x86_64.zip`, `-windows-arm64.zip`: `seedpipe.exe`, C runtime linked in |
| FreeBSD | x86_64 | `seedpipe-X.Y.Z-freebsd-x86_64.tar.gz` |
| Desktop HLS (optional) | macOS universal; Linux x86_64, aarch64; Windows x86_64, ARM64 | `seedpipe-X.Y.Z-NAME-hls.tar.gz` (Windows: `.zip`): `seedpipe` plus `seedpipe-hls-worker`, for [browser playback of MKV](#desktop-browser-playback-with-hls); needs GStreamer |
| Android TV | arm64-v8a, armeabi-v7a | `seedpipe-tv-X.Y.Z.apk`: the TV app with the engine built in, for both; `seedpipe-tv-X.Y.Z-armeabi-v7a.apk`, `-arm64-v8a.apk`: smaller, for one ABI; `seedpipe-tv-X.Y.Z-yaos.apk`: the same for Yandex stations |
| Android (command line) | arm64-v8a, armeabi-v7a | `seedpipe-X.Y.Z-android-arm64-v8a.tar.gz`, `-android-armeabi-v7a.tar.gz`: a standalone binary for Termux or adb |
| Browser extension | Chrome 140 or newer | `seedpipe-browser-X.Y.Z.zip`: the [Chrome extension](browser-extension.md), to unpack and load; from 1.4.0 |
| Docker | amd64, arm64, arm/v7 | `ghcr.io/lieranderl/seedpipe:X.Y.Z`, and `latest` for the newest stable release |

Each archive holds one directory, `seedpipe-X.Y.Z-NAME/`, with the binary, README, LICENSE, NOTICE and THIRD-PARTY-LICENSES.txt; an `-hls` archive also holds `seedpipe-hls-worker` and HLS.md. The [release workflow](release.md) builds, size-gates and checksums every artefact, and signs them where keys are configured; [Artefacts](release.md#artefacts) describes every file.

### Linux, FreeBSD and macOS archives

```bash
v=1.4.0   # set this to the version you want from the Releases page
base=https://github.com/lieranderl/seedpipe/releases/download/v$v
curl -LO "$base/seedpipe-$v-linux-x86_64.tar.gz" -LO "$base/SHA256SUMS"
sha256sum -c SHA256SUMS --ignore-missing
tar -xzf "seedpipe-$v-linux-x86_64.tar.gz"
sudo install "seedpipe-$v-linux-x86_64/seedpipe" /usr/local/bin/
seedpipe --version
```

Set `v` to the latest version and swap `linux-x86_64` for your platform's name from the table. On macOS, where `sha256sum` may be missing, compare `shasum -a 256 FILE` with the file's line in `SHA256SUMS`. `gh attestation verify FILE --repo lieranderl/seedpipe` (GitHub CLI 2.49 or later) also checks that a file was built by this repository's release workflow; see [Checking a download](release.md#checking-a-download).

### Windows archive

Unpack the Windows zip and put `seedpipe.exe` on your `PATH`;
`Get-FileHash seedpipe-X.Y.Z-windows-x86_64.zip` prints the SHA-256 to
compare with `SHA256SUMS`.

## From source

| Requirement | Notes |
|---|---|
| Rust 1.95 or newer | [rustup.rs](https://rustup.rs) |
| A C compiler | Whatever `cc` finds; CMake is not needed |
| NASM | Windows x86_64 only (or set `AWS_LC_SYS_PREBUILT_NASM=1`) |

```bash
git clone https://github.com/lieranderl/seedpipe.git && cd seedpipe
cargo build --locked --release -p seedpipe
# the binary is target/release/seedpipe (seedpipe.exe on Windows)
```

seedpipe is pure Rust plus two C crypto libraries (ring and aws-lc), so it builds wherever Rust has a standard library. The [`Makefile`](../Makefile) wraps the common builds, including cross-builds for Linux and Android: run `make` to list the targets.

## Build features

Every release build has the default features: the archives for all platforms, Homebrew, Scoop, the Docker image and the engine in the TV APK. The others need a build from source.

| Cargo feature | Default | Adds |
|---|---|---|
| `persist` | on | Library, resume marks and settings survive restarts |
| `web-ui` | on | The web console at `/ui`, and phone pairing by QR code |
| `api-docs` | on | The interactive API reference at `/api/docs` |
| `lampa` | on | The Lampa plugin at `/seedpipe.js` |
| `dlna` | on | `serve --dlna`: a read-only DLNA media server for smart TVs, Kodi and VLC on the LAN (off until you pass it) |
| `proxy` | off | `--proxy socks5://…`, `--bind-interface`, `--bind-address` |
| `mse` | on | BitTorrent protocol encryption, `--encryption` |
| `blocklist` | off | An IP blocklist for peers, `--blocklist` |
| `mdns` | off | `serve --mdns` advertises the daemon as `HOST.local` (Unix only) |

A few things depend on the platform rather than on the build:

- **Desktop HLS** (`--web-hls`) is not on Android. The prebuilt worker comes in the `-hls` packages only (macOS, Linux x86_64 and aarch64, Windows); elsewhere, [build it yourself](../packaging/hls/README.md).
- **`seedpipe service`** supports Linux (systemd) and macOS (launchd).
- **Keeping the computer awake** while streaming works on macOS and Windows.

```bash
cargo build --locked --release -p seedpipe --features proxy,blocklist
cargo build --locked --release -p seedpipe --no-default-features --features persist   # smallest daemon
```

## Run as a service

`seedpipe service install` sets up a systemd user unit on Linux or a launchd agent on macOS, and can print a sandboxed system-wide unit. On Windows, run it under NSSM. See [Run as a service](guide.md#run-as-a-service).

```bash
seedpipe service install -- --web-ui
```
