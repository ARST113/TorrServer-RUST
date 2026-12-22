# Contributing to seedpipe

Thanks for your interest. Bug reports, measurements from real devices and swarms, and pull requests are all welcome. Everyone taking part is expected to follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## Before you start

- **Bugs.** Open an issue with the `seedpipe --version` output (on the TV, **Settings > About**), the platform, the command you ran and what you expected. For a stream that stalls, attach the scheduler's stall report: `seedpipe status INFO_HASH --debug`, or **Debug report** on a torrent's page in the web console. Leave out tokens, pairing codes, private-tracker URLs, and torrent names and IP addresses you would rather not publish; verbose logs (`-v`, `-vv`) contain both (see [PRIVACY.md](PRIVACY.md#logs)).
- **Security issues.** Do not open a public issue; see [SECURITY.md](SECURITY.md).
- **Larger changes.** Open an issue first to agree on the approach. The design and its trade-offs are in [docs/DESIGN.md](docs/DESIGN.md); the scheduler, memory budget and lifecycle rules there are load-bearing.

## Ground rules

- **Small and memory-bounded stays the point.** Measure the binary-size and resident-memory cost of every new dependency. Keep features that add dependencies behind an opt-in cargo feature. Prefer lazy, bounded caches. Add no always-on background work to the TV profile.
- **Tests come with the change.** Scheduler changes need a unit test and must keep the deterministic simulation green (`crates/testkit`); a simulator seed that once failed goes into `crates/testkit/tests/golden/regression_seeds.txt`.
- **Clippy is strict** (`-D warnings`), and **the tree is rustfmt-clean**: CI runs `cargo fmt --all --check` with rustfmt's defaults, so run `cargo fmt --all` before pushing.
- **The binary-size gate** fails a change that grows a release binary by more than 15% against `.github/size-baseline`. Shrink it, or raise the line in the same change and say why. See [docs/release.md](docs/release.md#binary-size-gate).
- **Docs follow the code.** User-visible behaviour is documented in the [README](README.md) and [docs](docs/), and the HTTP surface in [docs/openapi.yaml](docs/openapi.yaml); the API docs page is built from that spec and fails the build when an operation lacks its Try-it form. A change to what seedpipe stores or sends over the network also updates [PRIVACY.md](PRIVACY.md).
- **Russian guides.** A change to a guide that has a `.ru.md` version updates both, or the pull request says that the Russian one still needs it.
- **Every locale.** A new or changed user-visible string updates every locale the client has (English, Russian, Ukrainian, Belarusian, French, Simplified Chinese): the TV app's `I18n*.java`, the browser extension's `_locales` and `locales/be.json`, the Lampa plugin's tables in `seedpipe.js`, and the console and API catalogs in `crates/httpd/src/i18n`; or the pull request lists the locales still missing.
- **Note user-visible changes** under `## [Unreleased]` in [CHANGELOG.md](CHANGELOG.md), in the same pull request.

## Pull requests

Fill in the pull request template: what changed and why, how you tested it, and the checklist. Keep a pull request to one topic; a refactor that a fix needs goes in its own commit.

## License

seedpipe is licensed under the [Apache License 2.0](LICENSE). By submitting a contribution, you agree that it is licensed under the same license (inbound = outbound, as in section 5 of the license). There is no contributor license agreement, and a DCO sign-off (`Signed-off-by`) is not required.

## Build and test

The Makefile wraps the common steps and finds cargo, the Android SDK and NDK,
a JDK and adb on its own: `make` lists the targets, `make doctor` shows what
was found, `make check` runs clippy, the tests and the no-default-features
build, `make serve` starts the daemon with the web console, and `make tv`
builds, installs and starts the TV app. `make tv-test` runs the TV app's JVM
tests, `make licenses` writes `THIRD-PARTY-LICENSES.txt` with cargo-about
(`cargo install --locked --features cli cargo-about@0.9.3`), and `make image`
builds the OCI image for this machine's architecture (it needs Docker, zig
and cargo-zigbuild; see [docs/guide.md](docs/guide.md#docker)). Put your TV's
adb address in `.local.mk` (`TV_ADDR = 192.168.1.50:5555`).

The default build has the `persist`, `web-ui`, `api-docs`, `lampa`, `dlna` and
`mse` features; `proxy`, `blocklist` and `mdns` are opt-in
(`cargo build --release -p seedpipe --features mdns`), and `--all-features`
in the clippy and test commands covers them.

```bash
cargo test --locked --workspace --all-features --release
cargo test --locked -p seedpipe-engine -p seedpipe-httpd --release -- --include-ignored --nocapture
RUSTFLAGS="--cfg loom" CARGO_TARGET_DIR=target/loom cargo test -p seedpipe-store --test loom --release
CARGO_TARGET_DIR=target/miri cargo +nightly miri test -p seedpipe-store --test store miri_store_unsafe
cargo test --locked -p seedpipe-wire -p seedpipe-discovery
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo fmt --all --check
cargo +nightly fuzz run -O frame -- -max_total_time=1800
mkdir -p fuzz/corpus/range && cargo +nightly fuzz run -O range fuzz/corpus/range fuzz/seeds/range -- -max_total_time=600
cargo run --locked -p seedpipe-discovery --example metadata -- /path/to/public.torrent
```

CI ([`ci.yml`](.github/workflows/ci.yml)) runs that clippy command (warnings are errors), the no-default-features build and `cargo test --locked --workspace --all-features` on Linux, macOS and Windows; the binary-size gate on the static Linux x86_64 binary; cross builds for FreeBSD, Linux riscv64 and Linux i686; the Lampa plugin test; cargo-deny with `deny.toml`; cargo-about with `about.toml`; a `cargo check` with the minimum Rust version (1.95); and rustdoc. On pull requests, only Linux runs the portable `seedpipe-testkit` suite, including 10 random seeds. Main, merge queue and release runs keep the full suite on all three platforms (50 seeds on Linux and 10 elsewhere). `make check` covers the clippy, test and build steps on your own OS; run `cargo deny check`, `make licenses` and `node integrations/lampa/test.js` for the rest. The [Android workflow](.github/workflows/android.yml) builds the Android binaries and the TV app and runs its JVM tests (`make tv-test` locally). Changes under `.github/` or to the TV build and test scripts also run actionlint, ShellCheck and zizmor ([`lint-workflows.yml`](.github/workflows/lint-workflows.yml)), and CodeQL scans every change in a public repository. The [nightly workflow](.github/workflows/nightly.yml) runs the loom and Miri tests, 300 fresh simulation seeds in release mode, the fuzz targets (`frame`, `metadata`, `metainfo`, `container`, `range`), the cargo-deny advisory scan, and the ignored performance gates; the gates' numbers go to `SEEDPIPE_BENCH_OUT` and a run fails when a gated one is over 1.5 times its line in [`.github/perf-baseline`](.github/perf-baseline) (to accept a slower result, raise the line in the same change and say why). In a private repository it runs only when started by hand.

The randomized simulation in `crates/testkit/tests/sim_seeds.rs` runs its seeds in parallel, one per CPU (`SEEDPIPE_SIM_THREADS` changes that), and takes about three minutes in a debug build: the dev profile optimises `seedpipe-sched` and `seedpipe-testkit` while keeping debug assertions. `SEEDPIPE_SIM_SEED=n` reruns one seed; `SEEDPIPE_SIM_SEEDS` and `SEEDPIPE_SIM_SEED_BASE` pick the range. `slow_swarm_explore` is an ignored exploration test over the `slow_swarm` scenario; run it with `cargo test --locked -p seedpipe-testkit --release slow_swarm_explore -- --ignored --nocapture`.

The metadata example accepts a public v1 magnet or a public `.torrent` file. Optional `ip:port` arguments restrict discovery to those peers. The example prints the verified metadata size and elapsed time.
Set `SEEDPIPE_METADATA_TIMINGS=1` to print the first peer address, connection, metadata handshake, block, and verified result timings to standard error. The handshake event also reports the basic and extension handshake durations for the same peer.
Use `SEEDPIPE_METADATA_TIMINGS=trace` for individual requests and responses. Set `SEEDPIPE_METADATA_RUNS=2` to repeat the fetch with the same discovery sources and sockets.
Set `SEEDPIPE_METADATA_WARMUP=10` to let the DHT bootstrap for 10 s before timing starts, as it would in a running daemon.

For container interoperability, seed a single-file v1 fixture with a piece size of at least 32 KiB in both Transmission and qBittorrent. Supply the matching fixture and peer addresses.

```bash
export SEEDPIPE_INTEROP_TORRENT=/path/to/fixture.torrent
export SEEDPIPE_INTEROP_PAYLOAD=/path/to/fixture.bin
export SEEDPIPE_INTEROP_SEEDERS=192.0.2.10:56001,192.0.2.10:56002
cargo test --locked -p seedpipe-wire --test interop interop_handshake_metadata_and_block -- --ignored --nocapture
```

For the upload check, set `SEEDPIPE_INTEROP_LISTEN` to the host address and port reachable by a test leecher. Run `interop_upload_to_container_leecher` with the same test command, add the fixture and the listening endpoint to the leecher, and compare its downloaded file with the original.

## Workspace

| Path | Role |
|---|---|
| `crates/types` | Torrent geometry, ids, clock and memory-budget traits |
| `crates/sched` | Pure, synchronous block scheduler (deadlines, critical push, duplication, eviction choice) |
| `crates/testkit` | Deterministic swarm simulation and test helpers |
| `crates/wire` | BitTorrent handshakes, framing, TCP, uTP, and metadata exchange |
| `crates/discovery` | DHT, trackers, PEX, LSD, manual peers, and verified metadata retrieval |
| `crates/store` | Slab pool with a hard cap, lock-free block claims, verified zero-copy pieces |
| `crates/engine` | Torrent actor, peer tasks, hash pool, file readers, peer listener |
| `crates/httpd` | Byte-range streaming, TLS, token auth, control API, web console and metrics |
| `modules/persist-redb` | Optional daemon persistence: torrent metadata, resume positions, engine settings, known peers and the playback secret |
| `bin/seedpipe` | The `seedpipe` command line and daemon, and the release gate (`tests/release_gate.rs`) |
| `vendor/librqbit-bencode`, `vendor/librqbit-dualstack-sockets` | Patched copies of two rqbit crates, used through `[patch.crates-io]`; each `PATCH.md` says what changed and why |
| `fuzz` | cargo-fuzz targets (`frame`, `metadata`, `metainfo`, `container`, `range`), with corpora and seeds |
| `bench` | Benchmark and diagnosis scripts (A/B runs, seeks after idle, persistence footprint) and their recorded results in `bench/history` |
| `monitoring` | `collect.py`, a Prometheus configuration and a Grafana dashboard for `/metrics` (see its README) |
| `packaging` | The Homebrew formula and Scoop manifest templates, and the Docker Compose file |
| `integrations/lampa` | The Lampa plugin |
| `integrations/browser` | The Chrome extension |
| `android/tv` | The Android TV app (Java) around the engine |
| `docs` | The user guide, HTTP API (with `openapi.yaml`), Android TV, Lampa, design and release documents |
| `.github` | Workflows, their scripts (`.github/scripts`) and the binary-size and nightly perf baselines |

Releases are cut from tags by [`release.yml`](.github/workflows/release.yml); the process, secrets and checklists are in [docs/release.md](docs/release.md).
