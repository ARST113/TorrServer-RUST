//! The release gate (docs/release.md): what every published desktop binary must
//! do on its own OS. Persistence across an upgrade, auth, recovery after the
//! network drops, and idle memory after playback measured with the OS's own
//! process metrics.
//!
//! The daemon under test is this crate's binary, or a shipped artefact named by
//! SEEDPIPE_GATE_BIN, so the release workflow checks exactly what it publishes.
//! SEEDPIPE_GATE_PREVIOUS_BIN names the previous release: the upgrade test then
//! also writes state with it and reopens that state with the new binary.
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "../../../crates/engine/tests/support/mod.rs"]
mod support;

use std::{
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

use support::{Faults, Fixture, seeder};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::watch,
    task::JoinHandle,
};

fn gate_bin() -> PathBuf {
    std::env::var_os("SEEDPIPE_GATE_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_seedpipe")))
}

fn client() -> reqwest::Client {
    seedpipe_engine::http_client()
        .timeout(Duration::from_secs(120))
        .build()
        .unwrap()
}

struct Daemon {
    child: Child,
    base: String,
}

impl Daemon {
    /// `seedpipe serve` on a free loopback port, with `state` (or `--no-state`)
    /// and `token` (or none), ignoring any configuration in the environment.
    fn start(bin: &Path, state: Option<&Path>, token: Option<&str>, extra: &[&str]) -> Self {
        let mut child = Self::command(bin, "127.0.0.1:0", state, token, extra)
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap_or_else(|e| panic!("cannot run {}: {e}", bin.display()));
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let base = line.trim().to_owned();
        assert!(
            base.starts_with("http://"),
            "unexpected first line {line:?}"
        );
        Self { child, base }
    }

    fn command(
        bin: &Path,
        listen: &str,
        state: Option<&Path>,
        token: Option<&str>,
        extra: &[&str],
    ) -> Command {
        let mut command = Command::new(bin);
        command
            .args(["serve", "--listen", listen, "--no-dht", "--no-upnp"])
            .args(extra);
        for var in [
            "SEEDPIPE_CONFIG",
            "SEEDPIPE_LAN_CONTROL",
            "SEEDPIPE_LISTEN",
            "SEEDPIPE_STATE_DIR",
            "SEEDPIPE_TOKEN",
            "SEEDPIPE_CACHE",
            "SEEDPIPE_CACHE_BURST",
            "SEEDPIPE_PROFILE",
        ] {
            command.env_remove(var);
        }
        match state {
            Some(state) => command.env("SEEDPIPE_STATE_DIR", state),
            None => command.arg("--no-state"),
        };
        if let Some(token) = token {
            command.env("SEEDPIPE_TOKEN", token);
        }
        command
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    /// SIGTERM and a clean exit. Windows has no signal a test can send to a
    /// child without a console, so there the daemon is killed; everything the
    /// gate checks afterwards is durable once acknowledged.
    fn stop(mut self) {
        #[cfg(unix)]
        {
            rustix::process::kill_process(
                rustix::process::Pid::from_child(&self.child),
                rustix::process::Signal::TERM,
            )
            .unwrap();
            let status = self.child.wait().unwrap();
            assert!(status.success(), "clean shutdown: {status:?}");
        }
        #[cfg(not(unix))]
        {
            self.child.kill().unwrap();
            let _ = self.child.wait();
            // Windows releases a killed process's file locks a little later.
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// A tracker and a seeder that can drop off the network together: `down`
/// closes both listeners and cuts every open connection, `up` listens again on
/// the same ports. The seeder is reached through a relay, as the test seeder
/// itself cannot be stopped.
struct Swarm {
    seeder: SocketAddr,
    tracker: SocketAddr,
    relay: SocketAddr,
    down: watch::Sender<bool>,
    loops: Vec<JoinHandle<()>>,
}

impl Swarm {
    /// Up, with the tracker on `tracker_port` (0: any free port).
    async fn start(fx: &Fixture, tracker_port: u16) -> Self {
        let mut swarm = Self {
            seeder: seeder(fx, Faults::default()).await,
            tracker: SocketAddr::from(([127, 0, 0, 1], tracker_port)),
            relay: SocketAddr::from(([127, 0, 0, 1], 0)),
            down: watch::channel(true).0,
            loops: Vec::new(),
        };
        swarm.up().await;
        swarm
    }

    fn announce_url(&self) -> String {
        format!("http://{}/announce", self.tracker)
    }

    /// A .torrent for `fx` that announces to this swarm's tracker.
    fn torrent(&self, fx: &Fixture) -> Vec<u8> {
        torrent_announcing(fx, &self.announce_url())
    }

    async fn up(&mut self) {
        let (down, watch) = watch::channel(false);
        self.down = down;
        let tracker = bind(self.tracker).await;
        let relay = bind(self.relay).await;
        self.tracker = tracker.local_addr().unwrap();
        self.relay = relay.local_addr().unwrap();
        let mut body = Vec::new();
        let SocketAddr::V4(v4) = self.relay else {
            unreachable!("loopback IPv4")
        };
        body.extend_from_slice(&v4.ip().octets());
        body.extend_from_slice(&v4.port().to_be_bytes());
        let mut announce = format!("d8:intervali30e5:peers{}:", body.len()).into_bytes();
        announce.extend_from_slice(&body);
        announce.push(b'e');
        self.loops.push(tokio::spawn(accept_until_down(
            tracker,
            watch.clone(),
            move |mut socket, _| {
                let announce = announce.clone();
                async move {
                    let mut buf = [0u8; 4096];
                    let _ = socket.read(&mut buf).await;
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        announce.len()
                    );
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(&announce).await;
                }
            },
        )));
        let seeder = self.seeder;
        self.loops.push(tokio::spawn(accept_until_down(
            relay,
            watch,
            move |mut socket, _| async move {
                if let Ok(mut upstream) = TcpStream::connect(seeder).await {
                    let _ = tokio::io::copy_bidirectional(&mut socket, &mut upstream).await;
                }
            },
        )));
    }

    async fn down(&mut self) {
        self.down.send_replace(true);
        for task in self.loops.drain(..) {
            task.await.unwrap();
        }
    }
}

/// Listen on `addr` again although connections cut there linger in TIME_WAIT
/// (SO_REUSEADDR, which tokio sets by itself only on Unix), retrying while a
/// listener that just closed still holds it.
async fn bind(addr: SocketAddr) -> TcpListener {
    let listen = || -> std::io::Result<TcpListener> {
        let socket = tokio::net::TcpSocket::new_v4()?;
        socket.set_reuseaddr(true)?;
        socket.bind(addr)?;
        socket.listen(64)
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match listen() {
            Ok(listener) => return listener,
            Err(_) if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(e) => panic!("cannot listen on {addr}: {e}"),
        }
    }
}

/// Serve each connection with `serve` until `down` turns true, then close the
/// listener and every connection it accepted.
async fn accept_until_down<F, Fut>(listener: TcpListener, down: watch::Receiver<bool>, serve: F)
where
    F: Fn(TcpStream, SocketAddr) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let mut stop = down.clone();
    loop {
        tokio::select! {
            _ = stop.wait_for(|down| *down) => return,
            accepted = listener.accept() => {
                let Ok((socket, peer)) = accepted else { return };
                let work = serve(socket, peer);
                let mut down = down.clone();
                tokio::spawn(async move {
                    tokio::select! {
                        _ = down.wait_for(|down| *down) => {}
                        () = work => {}
                    }
                });
            }
        }
    }
}

fn torrent_announcing(fx: &Fixture, url: &str) -> Vec<u8> {
    let mut t = format!("d8:announce{}:{url}4:info", url.len()).into_bytes();
    t.extend_from_slice(&fx.meta_info);
    t.push(b'e');
    t
}

async fn add(client: &reqwest::Client, d: &Daemon, token: &str, torrent: &[u8]) {
    let r = client
        .post(format!("{}/api/v1/torrents", d.base))
        .bearer_auth(token)
        .header("content-type", "application/x-bittorrent")
        .body(torrent.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201, "{}", r.text().await.unwrap());
}

async fn playback_path(
    client: &reqwest::Client,
    d: &Daemon,
    token: &str,
    ih: &str,
    file: u32,
) -> String {
    let r = client
        .post(format!("{}/api/v1/torrents/{ih}/playback", d.base))
        .bearer_auth(token)
        .json(&serde_json::json!({ "file": file }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let v: serde_json::Value = r.json().await.unwrap();
    v["path"].as_str().unwrap().to_owned()
}

/// GET a playback path as a player would (no credentials), optionally a range.
async fn fetch(
    client: &reqwest::Client,
    base: &str,
    path: &str,
    range: Option<(u64, u64)>,
) -> (u16, Vec<u8>) {
    let mut request = client.get(format!("{base}{path}"));
    if let Some((first, last)) = range {
        request = request.header("range", format!("bytes={first}-{last}"));
    }
    let r = request.send().await.unwrap();
    let status = r.status().as_u16();
    (status, r.bytes().await.unwrap().to_vec())
}

// --- Persistence across an upgrade -------------------------------------------

/// Needs the persist feature; the other gate tests run in any build.
#[cfg(feature = "persist")]
mod upgrade {
    use super::*;

    fn temp_state(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("seedpipe-gate-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// Fixed so the state a release wrote (and committed) can find its tracker
    /// again; below every OS's ephemeral range.
    const UPGRADE_TRACKER_PORT: u16 = 28_391;
    const UPGRADE_TOKEN: &str = "release-gate-upgrade-token";
    const UPGRADE_PIECE_LEN: u32 = 256 * 1024;
    const UPGRADE_FILES: [u64; 2] = [2 * 1024 * 1024 + 99, 300 * 1024];
    const UPGRADE_SEED: u64 = 77;
    const UPGRADE_TITLE: &str = "Gate <Film>";
    const UPGRADE_RESUME_MS: u64 = 754_000;
    const UPGRADE_DURATION_MS: u64 = 3_600_000;
    const UPGRADE_CACHE_MIB: u64 = 96;

    fn upgrade_fixture() -> Fixture {
        Fixture::new(UPGRADE_PIECE_LEN, &UPGRADE_FILES, UPGRADE_SEED)
    }

    fn fixtures_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/upgrade")
    }

    /// What the old binary leaves behind: the torrent with details, a resume
    /// position, saved settings, and a playback link it signed.
    async fn write_old_state(bin: &Path, state: &Path, swarm: &Swarm, fx: &Fixture) -> String {
        let client = client();
        let ih = fx.info_hash.as_string();
        let d = Daemon::start(bin, Some(state), Some(UPGRADE_TOKEN), &[]);
        add(&client, &d, UPGRADE_TOKEN, &swarm.torrent(fx)).await;
        let edited = client
            .patch(format!("{}/api/v1/torrents/{ih}", d.base))
            .bearer_auth(UPGRADE_TOKEN)
            .json(&serde_json::json!({ "category": "movie", "title": UPGRADE_TITLE }))
            .send()
            .await
            .unwrap();
        assert_eq!(edited.status(), 200, "{}", edited.text().await.unwrap());
        let resumed = client
            .put(format!("{}/api/v1/torrents/{ih}/files/0/resume", d.base))
            .bearer_auth(UPGRADE_TOKEN)
            .json(&serde_json::json!({
                "position_ms": UPGRADE_RESUME_MS,
                "duration_ms": UPGRADE_DURATION_MS,
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resumed.status(), 204);
        let settings = client
            .put(format!("{}/api/v1/settings", d.base))
            .bearer_auth(UPGRADE_TOKEN)
            .json(&serde_json::json!({ "cache_mib": UPGRADE_CACHE_MIB }))
            .send()
            .await
            .unwrap();
        assert!(
            settings.status().is_success(),
            "{}",
            settings.text().await.unwrap()
        );
        let path = playback_path(&client, &d, UPGRADE_TOKEN, &ih, 0).await;
        let (status, bytes) = fetch(&client, &d.base, &path, None).await;
        assert_eq!(status, 200);
        assert!(bytes == fx.data[..UPGRADE_FILES[0] as usize]);
        d.stop();
        path
    }

    /// Open `state` with the binary under test and check that everything the old
    /// binary saved is there and the torrent still plays. `old_link`: a playback
    /// link the old binary signed, which must keep working (links in a committed
    /// fixture have long expired).
    async fn check_upgraded_state(state: &Path, fx: &Fixture, old_link: Option<&str>) {
        let client = client();
        let ih = fx.info_hash.as_string();
        let bin = gate_bin();
        let d = Daemon::start(&bin, Some(state), Some(UPGRADE_TOKEN), &[]);
        let api = |path: &str| {
            client
                .get(format!("{}{path}", d.base))
                .bearer_auth(UPGRADE_TOKEN)
                .send()
        };
        let list: Vec<serde_json::Value> =
            api("/api/v1/torrents").await.unwrap().json().await.unwrap();
        assert_eq!(list.len(), 1, "{list:?}");
        let entry = &list[0];
        assert_eq!(entry["info_hash"], ih);
        assert_eq!(entry["persisted"], true);
        assert_eq!(entry["title"], UPGRADE_TITLE);
        assert_eq!(entry["category"], "movie");
        assert_eq!(entry["size_bytes"], fx.data.len());
        let files: serde_json::Value = api(&format!("/api/v1/torrents/{ih}/files"))
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(files[0]["resume_position_ms"], UPGRADE_RESUME_MS, "{files}");
        assert_eq!(
            files[0]["resume_duration_ms"], UPGRADE_DURATION_MS,
            "{files}"
        );
        let settings: serde_json::Value =
            api("/api/v1/settings").await.unwrap().json().await.unwrap();
        assert_eq!(
            settings["saved"]["cache_mib"], UPGRADE_CACHE_MIB,
            "{settings}"
        );

        if let Some(link) = old_link {
            let (status, bytes) = fetch(&client, &d.base, link, None).await;
            assert_eq!(status, 200, "a link the old release signed");
            assert!(bytes == fx.data[..UPGRADE_FILES[0] as usize]);
        }
        let second = UPGRADE_FILES[0];
        let path = playback_path(&client, &d, UPGRADE_TOKEN, &ih, 1).await;
        let (status, bytes) = fetch(&client, &d.base, &path, None).await;
        assert_eq!(status, 200);
        assert!(
            bytes == fx.data[second as usize..],
            "bytes of a restored torrent"
        );
        d.stop();

        // What the new binary wrote back opens again.
        let d = Daemon::start(&bin, Some(state), Some(UPGRADE_TOKEN), &[]);
        let list: Vec<serde_json::Value> = client
            .get(format!("{}/api/v1/torrents", d.base))
            .bearer_auth(UPGRADE_TOKEN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["title"], UPGRADE_TITLE);
        d.stop();
    }

    fn copy_dir(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
        }
    }

    /// Every committed state (tests/fixtures/upgrade/<version that wrote it>)
    /// opens with this binary, and so does state the previous release writes now
    /// when SEEDPIPE_GATE_PREVIOUS_BIN names it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn state_from_older_releases_opens_after_an_upgrade() {
        let fx = upgrade_fixture();
        let swarm = Swarm::start(&fx, UPGRADE_TRACKER_PORT).await;
        let mut checked = 0;
        let mut versions: Vec<PathBuf> = std::fs::read_dir(fixtures_dir())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.join("seedpipe.redb").is_file())
            .collect();
        versions.sort();
        for committed in versions {
            let state = temp_state(&format!(
                "upgrade-{}",
                committed.file_name().unwrap().to_string_lossy()
            ));
            copy_dir(&committed, &state);
            check_upgraded_state(&state, &fx, None).await;
            let _ = std::fs::remove_dir_all(&state);
            checked += 1;
        }
        assert!(
            checked > 0,
            "no committed state in {}",
            fixtures_dir().display()
        );

        if let Some(previous) = std::env::var_os("SEEDPIPE_GATE_PREVIOUS_BIN") {
            let state = temp_state("upgrade-previous");
            let link = write_old_state(Path::new(&previous), &state, &swarm, &fx).await;
            check_upgraded_state(&state, &fx, Some(&link)).await;
            let _ = std::fs::remove_dir_all(&state);
        }
    }

    /// Write this binary's state as a committed upgrade fixture. Run it once per
    /// release whose storage format changed, so later releases keep opening it:
    ///
    /// SEEDPIPE_GATE_WRITE_FIXTURE=1 cargo test -p seedpipe --test release_gate -- --ignored write_upgrade_fixture
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "writes tests/fixtures/upgrade; run on purpose"]
    async fn write_upgrade_fixture() {
        if std::env::var_os("SEEDPIPE_GATE_WRITE_FIXTURE").is_none() {
            eprintln!("set SEEDPIPE_GATE_WRITE_FIXTURE=1 to write the fixture");
            return;
        }
        let fx = upgrade_fixture();
        let swarm = Swarm::start(&fx, UPGRADE_TRACKER_PORT).await;
        let state = temp_state("write-fixture");
        write_old_state(&gate_bin(), &state, &swarm, &fx).await;
        let out = fixtures_dir().join(env!("CARGO_PKG_VERSION"));
        let _ = std::fs::remove_dir_all(&out);
        std::fs::create_dir_all(&out).unwrap();
        std::fs::copy(state.join("seedpipe.redb"), out.join("seedpipe.redb")).unwrap();
        let _ = std::fs::remove_dir_all(&state);
        eprintln!("wrote {}", out.display());
    }
}

// --- Auth --------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn management_needs_the_token_and_links_are_signed() {
    const TOKEN: &str = "release-gate-token";
    let fx = Fixture::new(64 * 1024, &[200 * 1024, 100 * 1024], 3);
    let swarm = Swarm::start(&fx, 0).await;
    let client = client();
    let d = Daemon::start(&gate_bin(), None, Some(TOKEN), &[]);
    let torrents = format!("{}/api/v1/torrents", d.base);
    let status = |r: reqwest::Response| r.status().as_u16();
    assert_eq!(status(client.get(&torrents).send().await.unwrap()), 401);
    assert_eq!(
        status(
            client
                .get(&torrents)
                .bearer_auth("wrong")
                .send()
                .await
                .unwrap()
        ),
        401
    );
    // Tokens are accepted in headers only, never in a URL.
    let in_query = client
        .get(format!("{torrents}?token={TOKEN}"))
        .send()
        .await
        .unwrap();
    assert_eq!(status(in_query), 401);
    let header = client
        .get(&torrents)
        .header("x-seedpipe-token", TOKEN)
        .send();
    assert_eq!(status(header.await.unwrap()), 200);
    assert_eq!(
        status(
            client
                .get(&torrents)
                .bearer_auth(TOKEN)
                .send()
                .await
                .unwrap()
        ),
        200
    );
    let unauthorised_add = client
        .post(&torrents)
        .header("content-type", "application/x-bittorrent")
        .body(swarm.torrent(&fx))
        .send()
        .await
        .unwrap();
    assert_eq!(status(unauthorised_add), 401);
    add(&client, &d, TOKEN, &swarm.torrent(&fx)).await;

    let ih = fx.info_hash.as_string();
    let path = playback_path(&client, &d, TOKEN, &ih, 1).await;
    let offset = fx.file_offset(1) as usize;
    let (code, bytes) = fetch(&client, &d.base, &path, Some((1000, 4999))).await;
    assert_eq!(code, 206);
    assert!(bytes == fx.data[offset + 1000..offset + 5000]);
    // The signature covers the file: the same query on another file is refused.
    let other_file = path.replacen(&format!("/{ih}/1"), &format!("/{ih}/0"), 1);
    assert_ne!(other_file, path, "{path}");
    let (code, _) = fetch(&client, &d.base, &other_file, None).await;
    assert!(code == 401 || code == 403, "other file: {code}");
    let (stem, signature) = path.rsplit_once("playback=").unwrap();
    // The tag is hex: change the value of its last digit, not just its case.
    let mut forged = signature.as_bytes().to_vec();
    let last = forged.len() - 1;
    forged[last] = if forged[last] == b'0' { b'1' } else { b'0' };
    let forged = format!("{stem}playback={}", String::from_utf8(forged).unwrap());
    let (code, _) = fetch(&client, &d.base, &forged, None).await;
    assert!(code == 401 || code == 403, "forged link: {code}");
    let (code, _) = fetch(&client, &d.base, stem.trim_end_matches(['?', '&']), None).await;
    assert!(code == 401 || code == 403, "unsigned link: {code}");
    d.stop();

    // Without a token, the API answers only to local names (DNS rebinding) and
    // refuses cross-site writes.
    let d = Daemon::start(&gate_bin(), None, None, &[]);
    let torrents = format!("{}/api/v1/torrents", d.base);
    assert_eq!(status(client.get(&torrents).send().await.unwrap()), 200);
    let rebound = client
        .get(&torrents)
        .header("host", "attacker.example")
        .send();
    assert_eq!(status(rebound.await.unwrap()), 403);
    let cross_site = client
        .post(&torrents)
        .header("origin", "http://attacker.example")
        .header("content-type", "application/x-bittorrent")
        .body(swarm.torrent(&fx))
        .send()
        .await
        .unwrap();
    assert_eq!(status(cross_site), 403);
    d.stop();

    // Management from the network needs a token: the daemon refuses to start.
    let (status, stderr) = exit_within(
        Daemon::command(&gate_bin(), "0.0.0.0:0", None, None, &["--lan-control"]),
        Duration::from_secs(20),
    )
    .expect("--lan-control without a token started and kept running");
    assert!(!status.success(), "--lan-control without a token started");
    assert!(stderr.contains("requires a token"), "{stderr}");
}

/// Run `command` and return its exit status and stderr, or None (after
/// killing it) when it is still running after `limit`.
fn exit_within(mut command: Command, limit: Duration) -> Option<(ExitStatus, String)> {
    let stderr = tempfile::tempfile().unwrap();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr.try_clone().unwrap())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + limit;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let mut text = String::new();
    let mut stderr = stderr;
    stderr.seek(SeekFrom::Start(0)).unwrap();
    stderr.read_to_string(&mut text).unwrap();
    Some((status, text))
}

#[cfg(unix)]
#[test]
fn a_daemon_that_keeps_running_fails_the_check_in_time() {
    let started = Instant::now();
    let mut sleep = Command::new("sleep");
    sleep.arg("30");
    assert!(exit_within(sleep, Duration::from_millis(300)).is_none());
    assert!(started.elapsed() < Duration::from_secs(5));
    let mut fail = Command::new("sh");
    fail.args(["-c", "echo requires a token >&2; exit 2"]);
    let (status, stderr) = exit_within(fail, Duration::from_secs(10)).unwrap();
    assert_eq!(status.code(), Some(2));
    assert_eq!(stderr, "requires a token\n");
}

// --- Network recovery --------------------------------------------------------

/// Read `range` of `path` in the background and check it is still waiting
/// after a few seconds, so the data provably was not available yet.
async fn read_while_offline(
    client: &reqwest::Client,
    base: &str,
    path: &str,
    range: Option<(u64, u64)>,
) -> JoinHandle<(u16, Vec<u8>)> {
    let (client, base, path) = (client.clone(), base.to_owned(), path.to_owned());
    let read = tokio::spawn(async move { fetch(&client, &base, &path, range).await });
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(!read.is_finished(), "read finished with the swarm offline");
    read
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn playback_recovers_when_the_network_returns() {
    const TOKEN: &str = "release-gate-token";
    let fx = Fixture::new(256 * 1024, &[2 * 1024 * 1024, 16 * 1024 * 1024], 11);
    let ih = fx.info_hash.as_string();
    let mut swarm = Swarm::start(&fx, 0).await;
    let client = client();
    let d = Daemon::start(&gate_bin(), None, Some(TOKEN), &[]);

    // Offline from the start: the tracker and the only seeder are unreachable.
    swarm.down().await;
    add(&client, &d, TOKEN, &swarm.torrent(&fx)).await;
    let first = playback_path(&client, &d, TOKEN, &ih, 0).await;
    let read = read_while_offline(&client, &d.base, &first, None).await;
    let back = Instant::now();
    swarm.up().await;
    let (code, bytes) = tokio::time::timeout(Duration::from_secs(120), read)
        .await
        .expect("no recovery within 120 s of the network returning")
        .unwrap();
    assert_eq!(code, 200);
    assert!(bytes == fx.data[..2 * 1024 * 1024]);
    eprintln!(
        "recovered from a cold start offline in {:?}",
        back.elapsed()
    );

    // Offline mid-session: open peer connections are cut. The middle of the
    // second file was never requested, so it must come from the swarm again.
    swarm.down().await;
    let second = playback_path(&client, &d, TOKEN, &ih, 1).await;
    let range = (8 * 1024 * 1024, 9 * 1024 * 1024 - 1);
    let read = read_while_offline(&client, &d.base, &second, Some(range)).await;
    let back = Instant::now();
    swarm.up().await;
    let (code, bytes) = tokio::time::timeout(Duration::from_secs(120), read)
        .await
        .expect("no recovery within 120 s of the network returning")
        .unwrap();
    assert_eq!(code, 206);
    let offset = fx.file_offset(1) as usize;
    assert!(bytes == fx.data[offset + range.0 as usize..=offset + range.1 as usize]);
    eprintln!("recovered from a dropped swarm in {:?}", back.elapsed());
    d.stop();
}

// --- Idle memory after playback ----------------------------------------------

/// Resident memory of `pid` in bytes, from the OS's own metrics: /proc on
/// Linux, ps on macOS, and the working set from tasklist on Windows.
fn resident_bytes(pid: u32) -> u64 {
    if cfg!(target_os = "linux") {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
        let kib: u64 = status
            .lines()
            .find_map(|line| line.strip_prefix("VmRSS:"))
            .and_then(|value| value.trim().strip_suffix("kB"))
            .map(|value| value.trim().parse().unwrap())
            .expect("VmRSS in /proc/<pid>/status");
        kib * 1024
    } else if cfg!(windows) {
        // "seedpipe.exe","1234","Console","1","12,345 K" (separators vary by locale).
        let out = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let field = text.trim().rsplit("\",\"").next().unwrap();
        let kib: String = field.chars().filter(char::is_ascii_digit).collect();
        kib.parse::<u64>()
            .unwrap_or_else(|_| panic!("tasklist said {text:?}"))
            * 1024
    } else {
        let out = Command::new("ps")
            .args(["-o", "rss=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        let kib = String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse::<u64>()
            .unwrap();
        kib * 1024
    }
}

/// The ceiling on idle resident memory after playback: the cache budget the
/// daemon runs with plus room for code, runtime and allocator slack.
/// SEEDPIPE_GATE_IDLE_RSS_MIB overrides it.
const IDLE_CACHE_MIB: u64 = 32;
const IDLE_RSS_MIB: u64 = IDLE_CACHE_MIB + 48;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn idle_memory_after_playback_stays_bounded() {
    let limit_mib = std::env::var("SEEDPIPE_GATE_IDLE_RSS_MIB")
        .ok()
        .map(|v| v.parse::<u64>().expect("SEEDPIPE_GATE_IDLE_RSS_MIB in MiB"))
        .unwrap_or(IDLE_RSS_MIB);
    const TOKEN: &str = "release-gate-token";
    // Twice the cache: playback must evict.
    let fx = Fixture::new(1024 * 1024, &[2 * IDLE_CACHE_MIB * 1024 * 1024], 5);
    let swarm = Swarm::start(&fx, 0).await;
    let client = client();
    let cache = format!("{IDLE_CACHE_MIB}MiB");
    let d = Daemon::start(&gate_bin(), None, Some(TOKEN), &["--cache", &cache]);
    let started = resident_bytes(d.pid());
    add(&client, &d, TOKEN, &swarm.torrent(&fx)).await;
    let path = playback_path(&client, &d, TOKEN, &fx.info_hash.as_string(), 0).await;
    let (code, bytes) = fetch(&client, &d.base, &path, None).await;
    assert_eq!(code, 200);
    assert!(bytes == *fx.data);
    drop(bytes);
    let played = resident_bytes(d.pid());
    // Past the engine's sleep delay, with nothing reading.
    tokio::time::sleep(Duration::from_secs(10)).await;
    let idle = resident_bytes(d.pid());
    let mib = |bytes: u64| bytes as f64 / (1024.0 * 1024.0);
    let report = format!(
        "resident memory ({}): {:.1} MiB at start, {:.1} MiB after playing {} MiB, {:.1} MiB idle (limit {limit_mib} MiB)",
        std::env::consts::OS,
        mib(started),
        mib(played),
        fx.data.len() >> 20,
        mib(idle),
    );
    eprintln!("{report}");
    if let Some(summary) = std::env::var_os("GITHUB_STEP_SUMMARY") {
        use std::io::Write;
        if let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(summary) {
            let _ = writeln!(file, "- {report}");
        }
    }
    assert!(idle <= limit_mib << 20, "{report}");
    d.stop();
}
