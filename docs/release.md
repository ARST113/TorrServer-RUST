# Releasing seedpipe

How a release is built, gated, signed and published, and what a maintainer
sets up once. The workflow is [`.github/workflows/release.yml`](../.github/workflows/release.yml).

The [v1.1.0 release run](https://github.com/lieranderl/seedpipe/actions/runs/49611607006)
is a reference for the published binaries and size measurements. Validate workflow
changes with a release candidate before tagging a stable version.

## Versioning

seedpipe follows [Semantic Versioning 2.0](https://semver.org/spec/v2.0.0.html).

- **One product version.** `version` in `[workspace.package]` in
  `Cargo.toml` is the version of everything shipped: the binaries, the TV
  APK (its versionName, and the versionCode derived from it), the OCI image,
  the Homebrew and Scoop manifests and the Lampa plugin served by the daemon.
  Nothing else holds a version to bump: `android/tv/build.sh` injects the
  APK's version at build time.
- **Tags** are `vX.Y.Z`, and release candidates `vX.Y.Z-rc.N` (N from 1 to
  98). No other pre-release labels: the APK's versionCode is computed from
  these (see [versionCode](#versioncode)), and `.github/scripts/version.sh`
  rejects anything else.
- **From 1.0**, the `/api/v1` REST API, the CLI flags, the configuration and
  the storage format stay compatible across 1.x: a minor version (1.Y.0) may
  add to them, a patch version (1.Y.Z) only fixes, and a breaking change needs
  2.0. A new storage format comes with an [upgrade fixture](#upgrade-fixtures)
  so older state still opens. 1.0.0 keeps the REST API at `/api/v1`. Before
  1.0, a minor version (0.Y.0) could change any of these.
- **The REST API** is versioned by its path, `/api/v1`, not by the product
  version; `info.version` in [`openapi.yaml`](openapi.yaml) is that contract's
  version.
- **Build metadata** stays out of the version string. Next to it, a build
  shows the commit (12 digits, `-dirty` for a tree with uncommitted changes)
  and the commit date when it was built from a git checkout: the release
  workflow, `make release` and `android/tv/build.sh` set
  `SEEDPIPE_BUILD_COMMIT` and `SEEDPIPE_BUILD_DATE`.

Where the version is shown:

| Surface | Where |
|---|---|
| CLI | `seedpipe --version`, e.g. `seedpipe 0.2.0 (3f2a9c1d0b7e 2027-01-15, linux-x86_64)` |
| Web console | The footer, and **Settings > About** |
| REST API | `version` and `build` in `GET /api/v1/status` |
| Metrics | `seedpipe_build_info{version, commit, profile}` on `/metrics` |
| TV app | **Settings > About** |
| Lampa plugin | The version it shows: the daemon writes its own into the plugin it serves |

[`CHANGELOG.md`](../CHANGELOG.md) lists every user-visible change, in the
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) format. The release
notes are the section of the version being released.

## Desktop HLS package

The release builds an optional `-hls` archive for macOS universal, Windows
x86-64 and ARM64, and Linux x86-64 and ARM64. Each contains the standard
release daemon and its matching GStreamer worker. The workflow checks the
worker before packaging, signs it where configured, and includes the archive
in the release's `SHA256SUMS`. Users install GStreamer separately. See the
[HLS worker guide](../packaging/hls/README.md) for runtime requirements.

## Cutting a release

1. Set `version` in `[workspace.package]` in `Cargo.toml` to `X.Y.Z` (or
   `X.Y.Z-rc.N` for a candidate), and run `cargo check` so `Cargo.lock`
   follows. Nothing else carries the version, except the examples in
   [docs/install.md](install.md) (`v=X.Y.Z` and a pinned Docker tag): set them
   to a stable version.
2. In `CHANGELOG.md`, rename `## [Unreleased]` to `## [X.Y.Z] - YYYY-MM-DD`
   and start a new, empty `## [Unreleased]` above it. That section becomes the
   release notes; without one the release says so and lists the commits only.
3. If the storage format changed since the last committed fixture, add one
   for this version (see [Upgrade fixtures](#upgrade-fixtures)).
4. Commit through a pull request, so CI runs, and merge it.
5. Tag the merged commit `vX.Y.Z` and push the tag:
   `git tag -a vX.Y.Z -m "seedpipe X.Y.Z" && git push origin vX.Y.Z`.

The workflow then runs these jobs (the names are the job ids in
`release.yml`):

| Job | What it does |
|---|---|
| `meta` (shown as `version`) | Checks that the tag points to the triggering commit on `main` and matches the workspace version (`.github/scripts/version.sh`), derives the APK's versionCode, and finds the previous stable release for the upgrade test. API and download failures stop the release. A missing platform archive falls back to committed fixtures. |
| `ci` | Native tests, Clippy, rustfmt, web asset size, Lampa, the browser extension, cargo-deny (including advisories), MSRV and rustdoc. The release matrix handles all Unix builds and binary size checks. The licenses job generates notices once. |
| `licenses` | `THIRD-PARTY-LICENSES.txt`, once, from the tagged `Cargo.lock` (see [below](#artefacts)); every build job packs it |
| `linux` | Static musl binaries for x86_64, aarch64, armv7, i686 and riscv64, and a FreeBSD x86_64 binary, with `cargo zigbuild` (pinned zig and cargo-zigbuild, `.github/scripts/install-zigbuild.sh`) |
| `macos` | aarch64 and x86_64 builds joined with `lipo` into one universal binary; Developer ID signing and notarization when the secrets exist |
| `windows` | x86_64 and ARM64 (on a native `windows-11-arm` runner) MSVC builds with the C runtime linked in (`+crt-static`); Authenticode signing when the secret exists |
| `android` | The command-line binary for `arm64-v8a` and `armeabi-v7a` |
| `tv` | Runs JVM tests and builds both ABIs without credentials. A separate step signs the aligned APKs (the plain one, the `-yaos` one for Yandex stations and one for each ABI) with the same key and verifies each one's certificate, version and assets |
| `browser-extension` | Tests the Chrome extension and packs it with the release's version (`integrations/browser/pack.sh`) |
| `gate` | Unpacks the archive it will publish, checks that it holds README, LICENSE, NOTICE and THIRD-PARTY-LICENSES.txt and that `--version` names the version, commit and date, then runs the [release gate](#the-release-gate) against it, on Linux x86_64, Linux aarch64, macOS (arm64, and the x86_64 slice under Rosetta when available), Windows x86_64 and Windows ARM64 |
| `sums` | `SHA256SUMS` over every release file (the archives, the APKs, the browser extension and THIRD-PARTY-LICENSES.txt), and the Homebrew formula and Scoop manifest rendered from it (the `packages` artifact); when publishing from a public repository, a signed [build provenance attestation](#checking-a-download) for every file in it |
| `release` | Only when publishing, after `ci`, `gate`, `image-check` and `sums` pass. Creates the GitHub release as a draft with every file and `SHA256SUMS`, then publishes it (a prerelease for `-rc.N`), with the version's `CHANGELOG.md` section and GitHub's generated list of changes as notes. Refuses a tag whose release is already published. Runs in the `release` environment, so a required reviewer can hold it |
| `packages` | Pushes the formula to the tap and the manifest to the bucket, for stable releases, each when its variable and token are set |
| `image-check` | Builds all three OCI platforms and smoke-tests amd64 and arm64 on native runners without registry credentials |
| `image` | After GitHub publication, builds from the same Linux archives and pushes to `OCI_IMAGE` when configured. Only stable versions update `latest`. |

Every build job runs the [size gate](#binary-size-gate) on its binary. Release
builds start clean: no cache, so nothing a branch build wrote can reach a
published binary. (The `ci` job restores `main`'s cache for its tests; it
publishes nothing.)

`workflow_dispatch` rebuilds an existing tag: run it from the tag (**Use
workflow from** the tag, not a branch); from a branch the `meta` job fails.
It builds and gates only,
unless `publish` is ticked. A published release is never changed: its
archives are what users' checksums, the Homebrew formula and the Scoop
manifest name, and with [immutable releases](#github-settings-after-the-first-push)
GitHub refuses it anyway. So publishing a tag whose release is already
published fails; fix forward with a new patch version. A draft left by a run
that failed before publishing is deleted and created again. A tap or bucket
already at that version is left as it is. When publishing, the image is pushed
only after the GitHub release succeeded.

Publishing a stable release is also what running daemons see: their
[update check](guide.md#update-check) asks GitHub's `releases/latest` once a
day, so within about a day every `seedpipe serve` and TV app with the check on
shows the new version in the console, `GET /api/v1/status` and
`seedpipe status`, and the TV posts a notification that leads to its updater.
A prerelease (`-rc.N`) or a draft is never offered. The `release` job
publishes only once every file is attached, so the TV's updater, which looks
the APK up when it offers the release, always finds it.

### Artefacts

| File | Contents |
|---|---|
| `seedpipe-X.Y.Z-linux-x86_64.tar.gz`, `-linux-aarch64`, `-linux-armv7`, `-linux-i686`, `-linux-riscv64` | Static musl `seedpipe`, README, LICENSE, NOTICE and THIRD-PARTY-LICENSES.txt |
| `seedpipe-X.Y.Z-freebsd-x86_64.tar.gz` | `seedpipe` for FreeBSD, README, LICENSE, NOTICE and THIRD-PARTY-LICENSES.txt |
| `seedpipe-X.Y.Z-macos-universal.tar.gz` | arm64 + x86_64 `seedpipe`, README, LICENSE, NOTICE and THIRD-PARTY-LICENSES.txt |
| `seedpipe-X.Y.Z-windows-x86_64.zip`, `-windows-arm64.zip` | `seedpipe.exe`, README, LICENSE, NOTICE and THIRD-PARTY-LICENSES.txt |
| `seedpipe-X.Y.Z-android-arm64-v8a.tar.gz`, `-android-armeabi-v7a` | The command-line binary for Android (see [Android TV](android-tv.md#standalone-binary)), README, LICENSE, NOTICE and THIRD-PARTY-LICENSES.txt |
| `seedpipe-tv-X.Y.Z.apk` | The TV app, release-signed. Named `seedpipe-tv-X.Y.Z-debug-signed.apk` when the keystore secret is missing, which warns in a release candidate or an unpublished build; a published stable release fails instead, and also fails without `TV_RELEASE_CERT_SHA256` |
| `seedpipe-tv-X.Y.Z-yaos.apk` | The same app for Yandex stations, without `REQUEST_INSTALL_PACKAGES` (`android/tv/build.sh --yaos`): its updater names this file instead of installing it. Signed and checked like the other APK, with the same key, so the two install over each other; `-yaos-debug-signed.apk` likewise |
| `seedpipe-tv-X.Y.Z-armeabi-v7a.apk`, `-arm64-v8a.apk` | The TV app with one ABI's library (`android/tv/build.sh --abi=ABI`), about half the download. Signed and checked like the others, with the same key and versionCode, so they install over each other; `-debug-signed.apk` likewise. The in-app updater prefers the one for the ABI the installed app runs as |
| `seedpipe-browser-X.Y.Z.zip` | The [Chrome extension](browser-extension.md) to load unpacked, with LICENSE and NOTICE. No binary in it |
| `THIRD-PARTY-LICENSES.txt` | The same third-party notices every archive, the APK and the image carry |
| `SHA256SUMS` | `sha256sum -c SHA256SUMS --ignore-missing` checks a download |

Each archive holds one directory, `seedpipe-X.Y.Z-NAME/`. `seedpipe --version`
prints the version, the commit and its date, and the platform, for example
`seedpipe 0.2.0 (3f2a9c1d0b7e 2027-01-15, linux-x86_64)`. The release jobs
compile these in through `SEEDPIPE_BUILD_COMMIT` and `SEEDPIPE_BUILD_DATE`, as
`make release` and `android/tv/build.sh` do from a git checkout; a plain
`cargo build` prints only the version and platform.

LICENSE is the root [`LICENSE`](../LICENSE), the Apache-2.0 text, and NOTICE
is the root [`NOTICE`](../NOTICE): seedpipe's copyright line and the notice of
the vendored librqbit-bencode and librqbit-dualstack-sockets, as their license
requires (each one's `PATCH.md`,
[`vendor/librqbit-bencode/PATCH.md`](../vendor/librqbit-bencode/PATCH.md) and
[`vendor/librqbit-dualstack-sockets/PATCH.md`](../vendor/librqbit-dualstack-sockets/PATCH.md),
lists what seedpipe changed in it).

THIRD-PARTY-LICENSES.txt holds the license texts and copyright lines of every
crate linked into a release binary, then those of the web console's bundled
assets (Datastar, daisyUI, Tailwind CSS, Lucide) and the TV app's Material
Symbols icon. The release workflow's `licenses` job writes it once, from the
tagged `Cargo.lock`, with
[`.github/scripts/third-party-licenses.sh`](../.github/scripts/third-party-licenses.sh):
[cargo-about](https://github.com/EmbarkStudios/cargo-about) 0.9.3 with
[`about.toml`](../about.toml) (the release targets, all features, no dev or
build dependencies) and the [`about.hbs`](../about.hbs) template. Every
archive and the release itself carry it; the OCI image has it with LICENSE
and NOTICE under `/usr/share/doc/seedpipe/`, Homebrew installs all three
into the formula's doc directory, and the TV APK packs them as assets for
**Settings > About > Open-source licenses**. `about.toml` accepts exactly
the licenses `deny.toml` allows (a test checks the two lists match), and CI
runs the script on every push, so a dependency under any other license fails
there, not at release time. To write it locally (`make image` does this
first):

```bash
cargo install --locked --features cli cargo-about@0.9.3
```

```bash
make licenses
```

`android/tv/build.sh` packs `THIRD-PARTY-LICENSES.txt` from the repository
root when it is there and warns when it is not; the release job fails an APK
without it.

### Checking a download

```bash
sha256sum -c SHA256SUMS --ignore-missing
gh attestation verify seedpipe-X.Y.Z-linux-x86_64.tar.gz --repo lieranderl/seedpipe
```

The second command checks that the file was built by this repository's
release workflow, from the tagged commit (GitHub CLI 2.49 or later). Build
provenance attestations are free for public repositories; a private one
skips the step, and the run carries none.

## Secrets and variables

Everything is optional but the TV release key: without a secret, its step is
skipped and the run says so. No secret is ever written to a repository or an
artefact. A published
stable release fails without `TV_KEYSTORE_BASE64` and
`TV_RELEASE_CERT_SHA256`; a release candidate or a build-only run gets a
debug-signed APK instead.

Secrets live in two [environments](https://docs.github.com/en/actions/managing-workflow-runs-and-deployments/managing-deployments/managing-environments-for-deployment),
not at repository level, so a workflow on another branch cannot read them:

| Environment | Jobs | Holds | Protection |
|---|---|---|---|
| `release-signing` | `macos`, `windows`, `tv` | The `APPLE_*`, `WINDOWS_*` and `TV_*` secrets and variables | Deployment branches and tags: `main` and `v*` only |
| `release` | `release`, `packages`, `image` (when publishing) | `HOMEBREW_*`, `SCOOP_*`, `OCI_*` | The same refs, and a required reviewer. Each of these jobs asks for its own approval |

A build-only dispatch (`publish` unticked) still runs the signing jobs, so the
artefacts it gates are signed; it does not enter `release`.

| Name | Kind | Used for |
|---|---|---|
| `TV_KEYSTORE_BASE64` | secret | The APK release keystore, base64 |
| `TV_KEYSTORE_PASSWORD`, `TV_KEY_ALIAS`, `TV_KEY_PASSWORD` | secrets | Its password, key alias and key password |
| `TV_RELEASE_CERT_SHA256` | variable | The release certificate's SHA-256: 64 hex digits, colons and case ignored (keytool's whole `SHA256: AB:CD:...` line works too). A release signed by any other key fails, because no installed copy could update to it |
| `APPLE_CERTIFICATE_P12`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY` | secrets | Developer ID Application certificate (base64 .p12) and its identity, e.g. `Developer ID Application: Name (TEAMID)` |
| `APPLE_NOTARY_KEY`, `APPLE_NOTARY_KEY_ID`, `APPLE_NOTARY_ISSUER` | secrets | An App Store Connect API key (base64 .p8) for `notarytool` |
| `WINDOWS_CERTIFICATE_PFX`, `WINDOWS_CERTIFICATE_PASSWORD` | secrets | Authenticode certificate (base64 .pfx) |
| `WINDOWS_TIMESTAMP_URL` | variable | RFC 3161 timestamp server (default `http://timestamp.digicert.com`) |
| `HOMEBREW_TAP`, `HOMEBREW_TAP_TOKEN` | variable, secret | Tap repository (`lieranderl/homebrew-seedpipe`, so users run `brew install lieranderl/seedpipe/seedpipe`) and a token that can push to it: a fine-grained token with `contents: write` on that repository only. The job writes `Formula/seedpipe.rb` |
| `SCOOP_BUCKET`, `SCOOP_BUCKET_TOKEN` | variable, secret | Bucket repository (`lieranderl/scoop-seedpipe`) and a token that can push to it, scoped the same way. The job writes `bucket/seedpipe.json` |
| `OCI_IMAGE` | variable | Image name: `ghcr.io/lieranderl/seedpipe`. ghcr.io uses the workflow token |
| `OCI_USERNAME`, `OCI_PASSWORD` | secrets | Credentials for another registry |

The tap and bucket repositories must exist with at least one commit (a README
will do): the job clones them and pushes to their default branch.

### The TV release key

Android installs an update only when it is signed by the same key as the
installed app; a different key means uninstalling, which deletes the library.
So the key is created once, kept outside the repository, and backed up.

```bash
keytool -genkeypair -keystore seedpipe-tv-release.jks -alias seedpipe \
  -keyalg RSA -keysize 4096 -validity 10000 -dname "CN=Seedpipe"
base64 < seedpipe-tv-release.jks          # the TV_KEYSTORE_BASE64 secret
keytool -list -v -keystore seedpipe-tv-release.jks | grep 'SHA256:'   # TV_RELEASE_CERT_SHA256
```

To sign locally with it, `android/tv/build.sh` reads `SEEDPIPE_TV_KEYSTORE`,
`SEEDPIPE_TV_KEYSTORE_PASS`, `SEEDPIPE_TV_KEY_ALIAS` and
`SEEDPIPE_TV_KEY_PASS` (passwords are passed to `apksigner` through the
environment, never the command line). Without `SEEDPIPE_TV_KEYSTORE` it signs
with the per-machine debug key, and such an APK cannot update a release
install, nor the reverse.

### versionCode

`.github/scripts/version.sh` derives the APK's versionCode from the workspace
version: `major × 10,000,000 + minor × 10,000 + patch × 100 + suffix`, where
the suffix is 99 for a release and N for `-rc.N`. Every later version, and
each release after its candidates, gets a larger code, so Android accepts it
as an update. 0.1.0 is 10099, above the 1 that earlier development builds
carried, so a new build updates one signed with the same debug key. `build.sh`
injects the code and name with `aapt2 link --replace-version`;
`SEEDPIPE_TV_VERSION_CODE` overrides the code. The `tv` job checks the
built APK carries both.

## Binary-size gate

`.github/scripts/size-gate.sh NAME FILE` compares an artefact with its line in
[`.github/size-baseline`](../.github/size-baseline) and fails when it grew more
than 15% (`SIZE_GATE_PERCENT`). CI runs it on every pull request and push to `main` for the
static Linux x86_64 binary (`ci.yml`, job `size`) and the Android binaries and
TV libraries (`android.yml`); the release jobs run it on everything they build.

- Growth past the limit: shrink it, or raise the line in the same change and
  say why in the commit.
- Shrinkage past the limit: the run notes it; lower the line to keep the
  savings.
- All workflow size checks require a baseline. A missing line fails the job
  and prints the measurement. Record it with `size-gate.sh --record NAME FILE`
  and review it before committing. PRs also check FreeBSD, i686 and RISC-V.
- macOS: Rust 1.100.1's `rust-objcopy` cannot load its `libLLVM.dylib`, so
  `strip = "symbols"` only warns there and leaves about 3.6 MB of symbols in.
  The release job and `make release` run Xcode's `strip` after the build, and
  the macOS lines are required so an unstripped binary fails the release.

## The release gate

`bin/seedpipe/tests/release_gate.rs` is the behaviour every published desktop
binary must keep. It runs in every `cargo test` against the freshly built
binary (the upgrade test only with the `persist` feature, the rest in any
build), and in the release workflow against the archive about to be
published (`SEEDPIPE_GATE_BIN`):

| Test | What it proves |
|---|---|
| `state_from_older_releases_opens_after_an_upgrade` | Every committed state under `bin/seedpipe/tests/fixtures/upgrade/` opens: the torrent, its title and category, a resume position and saved settings are there, the torrent plays, and what the new binary writes opens again. With `SEEDPIPE_GATE_PREVIOUS_BIN` (the workflow downloads the previous stable release's archive for the same platform), the old binary writes fresh state and a playback link it signed must still play after the upgrade |
| `management_needs_the_token_and_links_are_signed` | 401 without the token, with a wrong one or with it in the URL; a playback link plays its own file only, and a forged or unsigned link is refused; a tokenless daemon refuses rebound Host names and cross-site writes; `--lan-control` will not start without a token |
| `playback_recovers_when_the_network_returns` | With the tracker and the only seeder down, playback that starts offline completes once they come back on the same ports; a read of new data after the swarm drops mid-session completes too |
| `idle_memory_after_playback_stays_bounded` | After playing twice the cache through the daemon, idle resident memory read with the OS's own tools (`/proc/PID/status` on Linux, `ps` on macOS, `tasklist` on Windows) stays under the cache plus 48 MiB (`SEEDPIPE_GATE_IDLE_RSS_MIB` overrides). This is an absolute ceiling, not a growth gate: see [Not done](#not-done). The run prints the figures, and adds them to the job summary in CI |

Run it locally against any binary:

```bash
SEEDPIPE_GATE_BIN=/path/to/seedpipe cargo test -p seedpipe --test release_gate -- --nocapture
```

### Upgrade fixtures

`tests/fixtures/upgrade/0.1.0/seedpipe.redb` (74 KiB) was written by the
development tree that added the gate, before any release: no older storage
format is committed yet, so today the test proves that a build reopens the
state of the current format, not an upgrade across a format change. That
coverage starts with the first release that changes the format and commits its
own fixture next to this one, and with `SEEDPIPE_GATE_PREVIOUS_BIN` once a
previous release exists. The test torrent announces to a fixed loopback tracker port (28391),
so a fixture finds its tracker again. When a release changes what it stores,
add its own fixture next to the old ones, and keep the old ones: each later
release must still open all of them.
`tests/fixtures/upgrade/1.1.0/seedpipe.redb` is the first such fixture: 1.1.0
saves with each known peer how it answered (a byte per peer after the
addresses, which older builds skip).

```bash
SEEDPIPE_GATE_WRITE_FIXTURE=1 cargo test -p seedpipe --test release_gate -- --ignored write_upgrade_fixture
```

### TV app checklist (manual, before each release)

The APK needs devices, so it has no automated gate. Run this on one
`armeabi-v7a` device and one `arm64-v8a` device, with the release APK from
the workflow, and record the results in the release notes.

| # | Check | armeabi-v7a | arm64-v8a |
|---|---|---|---|
| 1 | **Fresh install**: `adb install seedpipe-tv-X.Y.Z.apk`; the app opens from the launcher and the service starts; `adb shell dumpsys package io.seedpipe.tv \| grep version` shows this release's versionCode and versionName | | |
| 2 | **Upgrade**: with the previous release installed and a library (a few torrents, one with a resume position), `adb install -r` the new APK, then the one for this ABI (`seedpipe-tv-X.Y.Z-ABI.apk`) over it; the library, the resume position and the Phone token survive both | | |
| 3 | **Key check**: `adb install -r` of a debug-signed build over the release fails with `INSTALL_FAILED_UPDATE_INCOMPATIBLE` (the key is what protects the library) | | |
| 4 | **Downgrade refused**: installing the previous release over the new one fails with `INSTALL_FAILED_VERSION_DOWNGRADE` | | |
| 5 | **D-pad**: every screen (Home, Continue watching, details, Edit, Settings, Phone) is reachable and leavable with the remote alone; focus is always visible; Back closes overlays and cancels buffering | | |
| 6 | **Player hand-off**: Play with no default asks for a player; **Just once** and **Always** both start playback; the default can be cleared in Settings | | |
| 7 | **Resume**: MX Player or Just Player stops part-way; the detail screen offers **Resume** at that time; VLC resumes from the estimated position | | |
| 8 | **Buffering**: the buffer screen shows rates and peers; Back during buffering returns at once and drops the lease | | |
| 9 | **Phone console**: the QR code signs a phone in; adding a torrent there appears on the TV within about 5 s | | |
| 10 | **Stop and restart**: **Settings > Phone and service > Stop Seedpipe** ends the service; opening the app starts it again with the library intact | | |
| 11 | **Logs**: `adb logcat -s Seedpipe` shows the engine's warnings | | |
| 12 | **DLNA**: off after a fresh install; with **Settings > Phone and service > DLNA for smart TVs** on, a DLNA client on the LAN (a smart TV, VLC or Kodi) lists **seedpipe on** the device name and plays a file; turned off again, the client can no longer browse it | | |
| 13 | **Local network (Android 17+ only)**: a fresh install asks for **Nearby devices** at launch; allowed, check 9 passes; declined, the app says how to allow it, the phone cannot reach the console, and playback on the TV still works | | |

## OCI image

The [`Dockerfile`](../Dockerfile) puts the static release binary on
`gcr.io/distroless/static-debian13:nonroot` (CA certificates for HTTPS
trackers and nothing else), running as UID 65532 with state on the `/data`
volume. It compiles nothing: the `image` job lays out a context with the
Linux artefacts per architecture (`.github/scripts/oci-context.sh`, which
`make image` uses too) and builds `linux/amd64`, `linux/arm64` and
`linux/arm/v7`. Users run it as in the [user guide](guide.md#docker), with
[`packaging/docker/compose.yaml`](../packaging/docker/compose.yaml).

```bash
docker run -d --name seedpipe -e SEEDPIPE_TOKEN="$(openssl rand -hex 16)" -v seedpipe:/data \
  -p 7373:7373 -p 6881:6881 -p 6881:6881/udp ghcr.io/lieranderl/seedpipe:X.Y.Z
```

Requests from outside the container are network control, so the image sets
`SEEDPIPE_LAN_CONTROL=1` and the daemon refuses to start without a token. UPnP
is off (`serve --no-upnp`); publish the BitTorrent port yourself. Append
`serve --no-upnp --web-ui` for the browser console. The binary is the release
build, with the default features; `serve --dlna` in a container also needs
host networking, for DLNA's multicast discovery (see the
[user guide](guide.md#dlna-for-smart-tvs)). The smoke test in the `image-check` job
checks `--version`, a healthy start with a token on a fresh volume (`/healthz`),
an authenticated API call, and the refusal without a token.

## Homebrew and Scoop

The `seedpipe` and `seedpipe-hls` templates live in `packaging/homebrew/`
and `packaging/scoop/`. `.github/scripts/render-packaging.sh VERSION SHA256SUMS
REPO_URL OUT_DIR` fills in the version, URLs and hashes, and fails if an
archive is missing from the sums. The `sums` job renders them on every run
(the `packages` artifact), and the `packages` job pushes them to the
configured tap and bucket for stable releases. The standard Homebrew formula
provides `brew services start seedpipe` for launchd or systemd. The optional
HLS packages use the matching `-hls` archives and install GStreamer as a
dependency. The Homebrew formula points the worker at Homebrew's GStreamer
libraries. The Scoop manifest uses `extras/gstreamer`. Both expose
`seedpipe-hls` and `seedpipe-hls-worker`.

## Google Play checklist

The TV app is not on Google Play yet. Before a first submission:

- **Format.** Play takes new apps only as an Android App Bundle (`.aab`);
  `android/tv/build.sh` builds an APK. A bundle needs `bundletool` and Play
  App Signing (upload key here, app signing key at Google), which changes how
  the [TV release key](#the-tv-release-key) is used. Not done.
- **Privacy policy URL**: [`PRIVACY.md`](../PRIVACY.md) at its GitHub URL on
  `main`. It covers the app, and the store listing must link it.
- **Data safety form**: no data collected or shared by the developers; no
  account, analytics, ads or crash reports. Network traffic to peers,
  trackers, the DHT and the router is what the user asked for and goes
  straight to those parties (PRIVACY.md lists it); with **DLNA for smart
  TVs** on (off by default), the library is shared with devices on the local
  network, which PRIVACY.md lists too. Data stays on the device and is
  deleted with the app.
- **Foreground service** (`FOREGROUND_SERVICE_SPECIAL_USE`, targetSdk 37):
  the Play Console declaration for `specialUse` asks for a justification and
  a video. Use the subtype text in `AndroidManifest.xml`: the service runs the
  streaming engine that serves the videos the user selects to a player on the
  device, and the console the user opens from a phone, until the user stops it
  in Settings. Show starting a stream and **Settings > Phone and service > Stop Seedpipe**.
- **TV quality**: leanback launcher entry, banner, D-pad navigation and no
  touch requirement (the [TV app checklist](#tv-app-checklist-manual-before-each-release)
  covers them).
- **Content policy**: the listing, screenshots and video use public-domain
  media only (Big Buck Bunny, Sintel, a Linux ISO), and name no other
  catalogue or site.
- **Self-update**: Play does not allow an app to update itself from outside
  Play, and restricts `REQUEST_INSTALL_PACKAGES`. A Play build must drop
  **Check for updates**, its permission and `UpdateReceiver`.
- **Licenses**: the app's **Settings > About > Open-source licenses** shows
  NOTICE, LICENSE and THIRD-PARTY-LICENSES.txt.

## GitHub settings after the first push

None of these live in files; apply them once in the repository settings.

- **Rulesets.** A branch ruleset on `main`: pull request required, no force
  push or deletion, linear history, and these status checks required:
  `test (ubuntu-24.04)`, `test (macos-15)`, `test (windows-2022)`,
  `size gate (linux x86_64)`, `cross build (x86_64-unknown-freebsd)`,
  `cross build (riscv64gc-unknown-linux-musl)`,
  `cross build (i686-unknown-linux-musl)`, `rustfmt`, `lampa plugin`, `browser extension`,
  `cargo-deny (bans licenses sources)`, `cargo-about`, `msrv (1.95)`,
  `rustdoc`, `cli (arm64-v8a)`, `cli (armeabi-v7a)`, `tv jvm tests` and
  `tv apk`. Not `cargo-deny (advisories)`, which may fail by design, nor
  `actionlint` and `zizmor`, which run on workflow and Android script changes. A tag ruleset on
  `refs/tags/v*`: only admins create, update or delete tags, since a tag is
  what publishes.
- **Environments** `release-signing` and `release`, as in
  [Secrets and variables](#secrets-and-variables), with the secrets moved
  there from repository level.
- **Code security**: secret scanning with push protection, Dependabot alerts
  (`.github/dependabot.yml` opens the update pull requests), private
  vulnerability reporting (what [`SECURITY.md`](../SECURITY.md) points to) and
  code scanning (CodeQL runs from `.github/workflows/codeql.yml`; turn off the
  default setup if offered, or it conflicts).
- **Releases**: turn on immutable releases. The `release` job creates a draft
  and publishes it once, which immutable releases allow.
- **Actions**: default workflow permissions "Read repository contents";
  Actions may not create or approve pull requests; fork pull requests from
  first-time contributors need approval.
- **Packages**: a new ghcr.io image starts private; make it public after the
  first push.

## The first release

Try the workflows in a private test repository first (a copy of this one
under another name), so that a mistake publishes nothing public:

1. Push `main` there. CI, Android builds and Workflow lint run on the push;
   fix them until they pass. In a private repository CodeQL is skipped, and
   the nightly workflow runs only when started by hand (**Actions > Nightly >
   Run workflow**), which is worth doing once.
2. Create the `release-signing` and `release` environments, and the TV key
   secrets if the APK there should be release-signed. Leave `HOMEBREW_TAP`,
   `SCOOP_BUCKET` and `OCI_IMAGE` unset, or point them at throwaway
   repositories and a throwaway image name, so nothing reaches the real tap,
   bucket or image.
3. On a branch, set the version to `0.1.0-rc.1`, commit, tag `v0.1.0-rc.1`
   and push the tag. A tag push always publishes: the run creates a
   prerelease in the test repository. For a candidate the `packages` job is
   skipped, the APK may be debug-signed (with a warning), the image is pushed
   only when `OCI_IMAGE` is set and never as `latest`, and the notes say there
   is no changelog section for `0.1.0-rc.1`. A private repository gets no
   provenance attestations.
4. Run **Actions > Release > Run workflow** from the tag `v0.1.0-rc.1` and
   **publish** unticked: it must build, sign and gate everything, skip
   `release` and `packages`, and build and smoke-test the image without
   entering the `release` environment.
5. Run it again with **publish** ticked: the `release` job must refuse,
   because `v0.1.0-rc.1` is already published.
6. Check the prerelease's files: `sha256sum -c SHA256SUMS`, `--version` of
   each binary, the [TV app checklist](#tv-app-checklist-manual-before-each-release)
   on the APK, and the rendered `seedpipe.rb` and `seedpipe.json` in the run's
   `packages` artifact (their URLs name the test repository).

Then, in the public repository:

1. Apply the [GitHub settings](#github-settings-after-the-first-push), and set
   the [secrets and variables](#secrets-and-variables): the TV key and
   `TV_RELEASE_CERT_SHA256` (a stable release fails without them),
   `HOMEBREW_TAP` and `SCOOP_BUCKET` with their tokens, and `OCI_IMAGE`.
   Create `lieranderl/homebrew-seedpipe` and `lieranderl/scoop-seedpipe` with
   a first commit.
2. Optionally publish `v0.1.0-rc.1` there too; it reaches no tap or bucket,
   and the image only as `0.1.0-rc.1`.
3. [Cut](#cutting-a-release) `v0.1.0`. Afterwards make the ghcr.io package
   public, and check what users run: `brew install lieranderl/seedpipe/seedpipe`,
   `scoop bucket add seedpipe https://github.com/lieranderl/scoop-seedpipe`
   then `scoop install seedpipe`, `docker pull ghcr.io/lieranderl/seedpipe:0.1.0`,
   and `gh attestation verify` on a download.

## Not verified yet

`v0.1.0-rc.1` ran in the private test repository and `v0.1.0-rc.2` in the
public one, both on 2026-12-04. On GitHub-hosted runners these worked: CI
called from the release on the tag; cargo-about in the `licenses` job; every
build (the musl targets with zig and cargo-zigbuild, FreeBSD, the macOS
universal binary, Windows x86_64 with `+crt-static` and Windows ARM64 on
`windows-11-arm`, the Android binaries and the TV APK with the pinned NDK,
build-tools and platform, debug-signed); `SHA256SUMS` and the rendered
manifests; the release gate on all five platforms (Linux x86_64 and aarch64,
macOS with both slices, Windows x86_64 and ARM64); and, for rc.2, the
draft-then-publish step (a pre-release with every archive, the APK, the
notices and `SHA256SUMS`), the provenance attestation (`gh attestation
verify` passes for a downloaded archive) and the multi-arch image push
(`ghcr.io/lieranderl/seedpipe:0.1.0-rc.2`, pullable anonymously). The
`release` environment asks for approval twice per run: once for the publish
job and once for the image job. Still unverified:

- Signing: none of the Apple, Windows or TV release-key secrets are set, so
  signtool's path on `windows-2022`, notarization (`jq` reading
  `notarytool --output-format json`; a bare binary cannot be stapled, so
  Gatekeeper checks the ticket online on first run) and the release-key check
  against `TV_RELEASE_CERT_SHA256` have not run. A stable release fails
  without the TV release key.
- The tap and bucket pushes: pre-releases skip them, so they first run at
  the first stable release.
- The PyPI packages (zig, cargo-zigbuild) are pinned by version, not hash.

## Not done

- **Idle-RSS growth gate**: failing on more than 3% growth of idle RSS on the
  loopback fixture. The gate has only the absolute ceiling above. A growth
  gate needs per-OS baselines measured on the hosted runners and a threshold
  that survives their noise; it is left for a maintainer once the workflow
  has run.
- **winget**: its manifests are submitted as pull requests to
  `microsoft/winget-pkgs`, which needs an account and review; not automated.
- **A Windows service**: `seedpipe service install` covers systemd and
  launchd; on Windows the [user guide](guide.md#run-as-a-service) uses NSSM.
- **An update notifier** for the binaries and the Docker image: nothing tells
  a user that a newer release exists. The TV app has one (**Settings > About >
  Check for updates**, [Android TV](android-tv.md#updating-and-uninstalling)),
  which reads the newest stable release's `SHA256SUMS` and its
  `seedpipe-tv-X.Y.Z-armeabi-v7a.apk` or `-arm64-v8a.apk` (installs up to
  1.3.0, and any release without those, use `seedpipe-tv-X.Y.Z.apk`), and
  names `seedpipe-tv-X.Y.Z-yaos.apk` to Yandex stations, so keep those names.
- **armv7 Linux** is built but never run: no hosted runner executes 32-bit ARM.
- **Intel macOS** runs only under Rosetta, never natively.
