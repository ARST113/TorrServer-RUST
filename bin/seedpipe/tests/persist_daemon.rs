//! `seedpipe serve` with a state directory (DESIGN §11.1): torrents and playback
//! links survive a clean restart and SIGKILL; a changed token revokes old links.
#![cfg(feature = "persist")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod isolated;

#[path = "../../../crates/engine/tests/support/mod.rs"]
mod support;

use std::{
    io::{BufRead, BufReader},
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};

#[cfg(feature = "web-ui")]
use support::stalling_seeder;
use support::{Faults, Fixture, seeder};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const TOKEN: &str = "test-token-1";

async fn tracker(peers: Vec<SocketAddr>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut body = Vec::new();
    for p in &peers {
        let SocketAddr::V4(v4) = p else { continue };
        body.extend_from_slice(&v4.ip().octets());
        body.extend_from_slice(&v4.port().to_be_bytes());
    }
    let mut msg = format!("d8:intervali30e5:peers{}:", body.len()).into_bytes();
    msg.extend_from_slice(&body);
    msg.push(b'e');
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            let msg = msg.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf).await;
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    msg.len()
                );
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(&msg).await;
            });
        }
    });
    format!("http://{addr}/announce")
}

async fn torrent(seed: u64) -> (Fixture, Vec<u8>) {
    let fx = Fixture::new(256 * 1024, &[2 * 1024 * 1024 + 99], seed);
    let peers = vec![seeder(&fx, Faults::default()).await];
    let url = tracker(peers).await;
    let mut t = format!("d8:announce{}:{url}4:info", url.len()).into_bytes();
    t.extend_from_slice(&fx.meta_info);
    t.push(b'e');
    (fx, t)
}

struct Daemon {
    child: Child,
    base: String,
}

impl Daemon {
    fn start(state: &Path, token: &str) -> Self {
        Self::start_with(state, token, &[])
    }

    fn start_with(state: &Path, token: &str, extra: &[&str]) -> Self {
        Self::start_on(state, token, "127.0.0.1:0", extra)
    }

    fn start_on(state: &Path, token: &str, listen: &str, extra: &[&str]) -> Self {
        // Windows releases a killed daemon's file locks some time after the
        // process ends, so a restart right after `sigterm` may find the state in
        // use and exit without an address line: retry that briefly there.
        let retry_until =
            std::time::Instant::now() + Duration::from_secs(if cfg!(windows) { 5 } else { 0 });
        let (child, line) = loop {
            let mut child = Command::new(env!("CARGO_BIN_EXE_seedpipe"))
                .envs(isolated::env())
                .args(["serve", "--listen", listen, "--no-dht", "--no-upnp"])
                .args(extra)
                .env_remove("SEEDPIPE_LAN_CONTROL")
                .env("SEEDPIPE_STATE_DIR", state)
                .env("SEEDPIPE_TOKEN", token)
                .env_remove("SEEDPIPE_CONFIG")
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()
                .unwrap();
            let mut line = String::new();
            BufReader::new(child.stdout.take().unwrap())
                .read_line(&mut line)
                .unwrap();
            if !line.is_empty() || std::time::Instant::now() >= retry_until {
                break (child, line);
            }
            let _ = child.wait();
            std::thread::sleep(Duration::from_millis(100));
        };
        // A wildcard listener is reached over loopback (Windows cannot dial 0.0.0.0).
        let base = line
            .trim()
            .replacen("http://0.0.0.0:", "http://127.0.0.1:", 1);
        let daemon = Self { child, base };
        assert!(
            daemon.base.starts_with("http://"),
            "unexpected first line {line:?}"
        );
        daemon
    }

    /// Stop the daemon and wait for it: SIGTERM, after which it must exit
    /// cleanly. Windows has no signal a test can send to a child without a
    /// console, so there it is killed and the graceful path goes untested;
    /// everything these tests check after a restart is durable once
    /// acknowledged, so it holds either way.
    fn sigterm(mut self) {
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
        }
    }

    fn sigkill(mut self) {
        self.child.kill().unwrap();
        let _ = self.child.wait();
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

fn client() -> reqwest::Client {
    seedpipe_engine::http_client()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap()
}

async fn add(d: &Daemon, body: &[u8]) -> serde_json::Value {
    let r = client()
        .post(format!("{}/api/v1/torrents", d.base))
        .bearer_auth(TOKEN)
        .header("content-type", "application/x-bittorrent")
        .body(body.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    serde_json::from_str(&r.text().await.unwrap()).unwrap()
}

async fn list(d: &Daemon) -> Vec<serde_json::Value> {
    let r = client()
        .get(format!("{}/api/v1/torrents", d.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    serde_json::from_str(&r.text().await.unwrap()).unwrap()
}

async fn playback_path(d: &Daemon, ih: &str) -> String {
    let r = client()
        .post(format!("{}/api/v1/torrents/{ih}/playback", d.base))
        .bearer_auth(TOKEN)
        .json_body(r#"{"file":0}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let v: serde_json::Value = serde_json::from_str(&r.text().await.unwrap()).unwrap();
    v["path"].as_str().unwrap().to_owned()
}

/// GET a playback path without credentials (as a player would).
async fn fetch(d: &Daemon, path: &str) -> (u16, Vec<u8>) {
    let r = client()
        .get(format!("{}{path}", d.base))
        .send()
        .await
        .unwrap();
    let status = r.status().as_u16();
    (status, r.bytes().await.unwrap().to_vec())
}

trait JsonBody {
    fn json_body(self, body: &'static str) -> Self;
}

impl JsonBody for reqwest::RequestBuilder {
    fn json_body(self, body: &'static str) -> Self {
        self.header("content-type", "application/json").body(body)
    }
}

fn state_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("seedpipe-daemon-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

/// `POST /api/v1/restart` restarts the engine inside the running process: the
/// address stays, the library and signed links keep working, and the daemon
/// still stops cleanly afterwards.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn engine_restarts_in_place_on_the_same_address() {
    let state = state_dir("in-place");
    let (fx, body) = torrent(23).await;
    let ih = fx.info_hash.as_string();
    let d = Daemon::start(&state, TOKEN);
    add(&d, &body).await;
    let path = playback_path(&d, &ih).await;
    let restart = client()
        .post(format!("{}/api/v1/restart", d.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(restart.status(), 202);
    // The listener stays bound: requests during the restart wait, then succeed.
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let all = loop {
        let response = client()
            .get(format!("{}/api/v1/torrents", d.base))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let all: Vec<serde_json::Value> = response.json().await.unwrap();
        // The restarted engine restores the record lazily.
        if all.first().is_some_and(|t| t["loaded"] == false) {
            break all;
        }
        assert!(std::time::Instant::now() < deadline, "no restart: {all:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(all[0]["info_hash"], ih);
    let (status, bytes) = fetch(&d, &path).await;
    assert_eq!(status, 200);
    assert!(bytes == *fx.data, "bytes differ after the engine restart");
    d.sigterm();
}

/// `seedpipe stop` asks the daemon to shut down through the API (so it needs
/// the token), waits for it to exit cleanly, and the state it saved loads.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stop_command_shuts_the_daemon_down_cleanly() {
    let state = state_dir("stop");
    let (_, body) = torrent(24).await;
    let mut d = Daemon::start(&state, TOKEN);
    add(&d, &body).await;
    let stop = |token: &str| {
        tokio::process::Command::new(env!("CARGO_BIN_EXE_seedpipe"))
            .args(["stop", "--server", &d.base])
            .env("SEEDPIPE_TOKEN", token)
            .output()
    };
    let refused = stop("wrong-token").await.unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("401"));
    assert!(d.child.try_wait().unwrap().is_none(), "still running");
    let stopped = stop(TOKEN).await.unwrap();
    assert!(
        stopped.status.success(),
        "{}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    let status = d.child.wait().unwrap();
    assert!(status.success(), "clean shutdown: {status:?}");
    let unreachable = stop(TOKEN).await.unwrap();
    assert_eq!(unreachable.status.code(), Some(69), "nothing to stop");

    let d = Daemon::start(&state, TOKEN);
    assert_eq!(list(&d).await.len(), 1);
    d.sigterm();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn torrents_and_playback_links_survive_restart() {
    let state = state_dir("restart");
    let (fx, body) = torrent(21).await;
    let ih = fx.info_hash.as_string();

    let d = Daemon::start(&state, TOKEN);
    let added = add(&d, &body).await;
    assert_eq!(added["persisted"], true);
    let path = playback_path(&d, &ih).await;
    let (status, bytes) = fetch(&d, &path).await;
    assert_eq!(status, 200);
    assert!(bytes == *fx.data);
    d.sigterm();
    assert!(state.join("seedpipe.redb").exists());

    let d = Daemon::start(&state, TOKEN);
    let all = list(&d).await;
    assert_eq!(all.len(), 1);
    assert_eq!(all[0]["info_hash"], ih);
    assert_eq!(all[0]["loaded"], false, "restored lazily");
    assert_eq!(all[0]["persisted"], true);
    // The link issued before the restart still plays, and loads the torrent.
    let (status, bytes) = fetch(&d, &path).await;
    assert_eq!(status, 200);
    assert!(bytes == *fx.data, "bytes differ after restart");
    assert_eq!(list(&d).await[0]["loaded"], true);
    d.sigterm();

    // A new token revokes links issued under the old one.
    let d = Daemon::start(&state, "test-token-2");
    let (status, _) = fetch(&d, &path).await;
    assert!(
        status == 401 || status == 403,
        "old link accepted: {status}"
    );
    d.sigterm();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn acknowledged_adds_and_removes_survive_sigkill() {
    let state = state_dir("sigkill");
    let mut expected: Vec<String> = Vec::new();
    for round in 0..=4u64 {
        let d = Daemon::start(&state, TOKEN);
        let ids: Vec<String> = list(&d)
            .await
            .iter()
            .map(|t| t["info_hash"].as_str().unwrap().to_owned())
            .collect();
        let mut sorted = ids.clone();
        sorted.sort();
        let mut want = expected.clone();
        want.sort();
        assert_eq!(sorted, want, "round {round}: state after SIGKILL");
        if round == 4 {
            d.sigterm();
            break;
        }
        // Add one, and in odd rounds remove the oldest; kill right after the
        // acknowledgement, with no clean shutdown.
        let (fx, body) = torrent(100 + round).await;
        add(&d, &body).await;
        expected.push(fx.info_hash.as_string());
        if round % 2 == 1 {
            let gone = expected.remove(0);
            let r = client()
                .delete(format!("{}/api/v1/torrents/{gone}", d.base))
                .bearer_auth(TOKEN)
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), 204);
        }
        d.sigkill();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_daemon_on_the_same_state_is_refused() {
    let state = state_dir("lock");
    let first = Daemon::start(&state, TOKEN);
    let out = Command::new(env!("CARGO_BIN_EXE_seedpipe"))
        .envs(isolated::env())
        .args(["serve", "--listen", "127.0.0.1:0", "--no-dht", "--no-upnp"])
        .arg("--state-dir")
        .arg(&state)
        .env_remove("SEEDPIPE_CONFIG")
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("another seedpipe is using"), "stderr: {err}");
    first.sigterm();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_state_bypasses_the_configured_directory() {
    let state = state_dir("no-state");
    let (_, body) = torrent(23).await;
    let d = Daemon::start_with(&state, TOKEN, &["--no-state"]);
    let added = add(&d, &body).await;
    assert!(added.get("persisted").is_none());
    d.sigterm();
    assert!(!state.exists());
    let d = Daemon::start_with(&state, TOKEN, &["--no-state"]);
    assert!(list(&d).await.is_empty());
    d.sigterm();
}

#[cfg(feature = "web-ui")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_ui_manages_torrents_with_a_browser_session() {
    let fixture = Fixture::named(
        256 * 1024,
        &[
            ("media <test>.mkv".into(), 2 << 20),
            ("extras.txt".into(), 500),
        ],
        24,
    );
    let (seeder, _) = stalling_seeder(&fixture).await;
    let url = tracker(vec![seeder]).await;
    let mut body = format!("d8:announce{}:{url}4:info", url.len()).into_bytes();
    body.extend_from_slice(&fixture.meta_info);
    body.push(b'e');
    let d = Daemon::start_with(&state_dir("web-ui"), TOKEN, &["--no-state", "--web-ui"]);
    let client = seedpipe_engine::http_client()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let ui = format!("{}/ui", d.base);
    assert_eq!(
        client
            .get(&ui)
            .header("host", "example.invalid")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let page = client.get(&ui).send().await.unwrap();
    assert!(page.text().await.unwrap().contains("Management token"));

    let login = |origin: &str| {
        client
            .post(format!("{ui}/session"))
            .header("origin", origin)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(format!("token={TOKEN}"))
    };
    assert_eq!(
        login("https://example.invalid")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let response = login(&d.base).send().await.unwrap();
    assert_eq!(response.status(), 303);
    let set_cookie = response.headers()["set-cookie"].to_str().unwrap();
    assert!(set_cookie.contains("HttpOnly"));
    let cookie = set_cookie.split(';').next().unwrap();
    let signed_in = client
        .get(&ui)
        .header("cookie", cookie)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(signed_in.contains("/ui/assets/datastar.js"));
    assert!(!signed_in.contains("/ui/assets/app.js"));
    assert_eq!(
        client
            .get(format!("{ui}/events"))
            .send()
            .await
            .unwrap()
            .status(),
        303
    );
    assert_eq!(
        client
            .get(format!("{}/api/v1/torrents", d.base))
            .header("cookie", cookie)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );

    let mut upload = b"--fixture\r\nContent-Disposition: form-data; name=\"category\"\r\n\r\nmusic\r\n--fixture\r\nContent-Disposition: form-data; name=\"title\"\r\n\r\nA <Film>\r\n--fixture\r\nContent-Disposition: form-data; name=\"torrent\"; filename=\"fixture.torrent\"\r\n\r\n".to_vec();
    upload.extend_from_slice(&body);
    upload.extend_from_slice(b"\r\n--fixture--\r\n");
    let added = client
        .post(format!("{ui}/torrents"))
        .header("origin", &d.base)
        .header("cookie", cookie)
        .header("content-type", "multipart/form-data; boundary=fixture")
        .body(upload)
        .send()
        .await
        .unwrap();
    assert!(added.text().await.unwrap().contains("Torrent added."));
    let hash = fixture.info_hash.as_string();
    let torrent_ui = format!("{ui}/torrents/{hash}");
    let files = client
        .get(format!("{torrent_ui}/files"))
        .header("cookie", cookie)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(files.contains("media &lt;test&gt;.mkv"));
    assert!(files.contains(r#"data-act="play" data-file="0""#));
    let magnet = client
        .get(format!("{torrent_ui}/magnet"))
        .header("cookie", cookie)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(magnet.contains(&format!("magnet:?xt=urn:btih:{hash}&amp;dn=")));
    assert!(magnet.contains("&amp;tr=http%3A%2F%2F127.0.0.1%3A"));
    let listed = list(&d).await;
    let uri = listed[0]["magnet_uri"].as_str().unwrap();
    assert!(uri.starts_with(&format!("magnet:?xt=urn:btih:{hash}&dn=")));
    assert!(uri.contains("&tr=http%3A%2F%2F127.0.0.1%3A"));

    let mut events = client
        .get(format!("{ui}/events"))
        .header("cookie", cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(events.headers()["content-type"], "text/event-stream");
    let mut rendered = String::new();
    while !rendered.contains(&hash) {
        let chunk = events.chunk().await.unwrap().unwrap();
        rendered.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(rendered.contains("datastar-patch-elements"));
    assert!(rendered.contains("A &lt;Film&gt;"));
    assert!(rendered.contains("data-category=\"music\""));
    assert!(rendered.contains("2.0 MiB"));
    let mut open_stream = None;
    for (query, prefix) in [("?file=0", "/stream/"), ("", "/playlist/")] {
        let response = client
            .post(format!("{torrent_ui}/playback{query}"))
            .header("origin", &d.base)
            .header("cookie", cookie)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        let (_, url) = response.split_once("readonly value=\"").unwrap();
        let (url, _) = url.split_once('\"').unwrap();
        let url = url.replace("&amp;", "&");
        let path = url.strip_prefix(&d.base).unwrap();
        assert!(path.starts_with(prefix) && path.contains('?'));
        if query.is_empty() {
            let (code, playlist) = fetch(&d, path).await;
            assert_eq!(code, 200);
            assert!(String::from_utf8(playlist).unwrap().contains("/stream/"));
        } else {
            let request = client.get(url);
            open_stream = Some(tokio::spawn(async move { request.send().await }));
        }
    }
    while !rendered.contains("Waiting") {
        let chunk = events.chunk().await.unwrap().unwrap();
        rendered.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(rendered.contains("media &lt;test&gt;.mkv"));
    assert!(rendered.contains("server buffer"));
    drop(events);
    let response = client
        .delete(torrent_ui)
        .header("origin", &d.base)
        .header("cookie", cookie)
        .send()
        .await
        .unwrap();
    assert!(response.text().await.unwrap().contains("Torrent removed."));
    open_stream.unwrap().abort();
    assert!(list(&d).await.is_empty());
    d.sigterm();
}

/// `add --temporary` is marked in `ls` and gone after a restart; adding the
/// torrent again without the flag keeps it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn temporary_adds_are_kept_only_once_added_again() {
    let state = state_dir("temporary-add");
    let (_, body) = torrent(27).await;
    let d = Daemon::start(&state, TOKEN);
    let file = state.join("fixture.torrent");
    std::fs::write(&file, body).unwrap();
    let file = file.to_str().unwrap();
    let run = async |d: &Daemon, args: &[&str]| {
        let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_seedpipe"))
            .envs(isolated::env())
            .args(args)
            .args(["--human", "--server", &d.base])
            .env("SEEDPIPE_TOKEN", TOKEN)
            .output()
            .await
            .unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(out.status.success(), "{stderr}");
        (String::from_utf8(out.stdout).unwrap(), stderr)
    };
    let (_, stderr) = run(&d, &["add", file, "--temporary"]).await;
    assert!(!stderr.contains("warning"), "{stderr}");
    let (listed, _) = run(&d, &["ls"]).await;
    assert!(listed.contains("(temporary)"), "{listed}");
    d.sigterm();

    let d = Daemon::start(&state, TOKEN);
    assert!(list(&d).await.is_empty(), "never saved");
    run(&d, &["add", file, "--temporary"]).await;
    run(&d, &["add", file]).await;
    let (listed, _) = run(&d, &["ls"]).await;
    assert!(!listed.contains("(temporary)"), "{listed}");
    let (_, stderr) = run(&d, &["add", file, "--temporary"]).await;
    assert!(stderr.contains("stays in the library"), "{stderr}");
    d.sigterm();

    let d = Daemon::start(&state, TOKEN);
    assert_eq!(list(&d).await.len(), 1, "kept");
    d.sigterm();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn add_flags_persist_torrent_details_and_list_sizes() {
    let state = state_dir("torrent-details");
    let (legacy, legacy_body) = torrent(25).await;
    let (fixture, body) = torrent(26).await;
    let d = Daemon::start(&state, TOKEN);
    add(&d, &legacy_body).await;
    let file = state.join("fixture.torrent");
    std::fs::write(&file, body).unwrap();
    let flags = [
        ("--category", "movie"),
        ("--title", "A <Film>"),
        ("--original-title", "映画"),
        ("--poster-url", "https://example.test/poster.jpg"),
        ("--description-url", "https://example.test/film"),
    ];
    let result = tokio::process::Command::new(env!("CARGO_BIN_EXE_seedpipe"))
        .envs(isolated::env())
        .arg("add")
        .arg(&file)
        .args(["--server", &d.base])
        .env("SEEDPIPE_TOKEN", TOKEN)
        .args(flags.iter().flat_map(|(key, value)| [key, value]))
        .output()
        .await
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let added: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(added["title"], "A <Film>");
    assert_eq!(added["category"], "movie");
    assert_eq!(added["size_bytes"], fixture.data.len());
    let duplicate = client()
        .post(format!("{}/api/v1/torrents", d.base))
        .bearer_auth(TOKEN)
        .header("content-type", "application/json")
        .body(
            serde_json::json!({"link": fixture.info_hash.as_string(), "title": "Replacement"})
                .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(duplicate.status(), 200);
    let duplicate: serde_json::Value =
        serde_json::from_str(&duplicate.text().await.unwrap()).unwrap();
    assert_eq!(duplicate["title"], "A <Film>");
    d.sigterm();

    let d = Daemon::start(&state, TOKEN);
    let summaries = list(&d).await;
    let find = |hash: seedpipe_engine::Id20| {
        summaries
            .iter()
            .find(|entry| entry["info_hash"] == hash.as_string())
            .unwrap()
    };
    let restored = find(fixture.info_hash);
    assert_eq!(restored["loaded"], false);
    assert_eq!(restored["title"], "A <Film>");
    assert_eq!(restored["category"], "movie");
    assert_eq!(restored["original_title"], "映画");
    assert_eq!(restored["poster_url"], "https://example.test/poster.jpg");
    assert_eq!(restored["description_url"], "https://example.test/film");
    assert_eq!(restored["size_bytes"], fixture.data.len());
    assert_eq!(restored["connected_seeders"], 0);
    let old = find(legacy.info_hash);
    assert!(old.get("title").is_none());
    assert_eq!(old["category"], "none");
    assert_eq!(old["size_bytes"], legacy.data.len());

    let filter = |query: &str| {
        client()
            .get(format!("{}/api/v1/torrents?{query}", d.base))
            .bearer_auth(TOKEN)
    };
    for (query, expected) in [
        ("category=movie&q=FILM", vec![fixture.info_hash]),
        ("category=none&q=FIXTURE", vec![legacy.info_hash]),
        ("category=music&q=FILM", vec![]),
    ] {
        let result = filter(query).send().await.unwrap();
        assert_eq!(result.status(), 200);
        let result: Vec<serde_json::Value> =
            serde_json::from_str(&result.text().await.unwrap()).unwrap();
        let ids: Vec<_> = result
            .iter()
            .map(|item| item["info_hash"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            expected.iter().map(|id| id.as_string()).collect::<Vec<_>>()
        );
    }
    let invalid = filter("category=unknown").send().await.unwrap();
    assert_eq!(invalid.status(), 400);
    let human = tokio::process::Command::new(env!("CARGO_BIN_EXE_seedpipe"))
        .envs(isolated::env())
        .args([
            "ls",
            "--human",
            "--category",
            "movie",
            "--search",
            "映画",
            "--server",
            &d.base,
        ])
        .env("SEEDPIPE_TOKEN", TOKEN)
        .output()
        .await
        .unwrap();
    assert!(human.status.success());
    let human = String::from_utf8(human.stdout).unwrap();
    assert!(human.contains("A <Film>"));
    assert!(human.contains("2.0 MiB"), "{human}");
    assert!(human.contains("Movie"));
    assert!(!human.contains(&legacy.info_hash.as_string()));
    // `files` asks the daemon (no swarm lookup) for the index playback --file takes.
    let files = tokio::process::Command::new(env!("CARGO_BIN_EXE_seedpipe"))
        .envs(isolated::env())
        .args(["files", &fixture.info_hash.as_string(), "--server", &d.base])
        .env("SEEDPIPE_TOKEN", TOKEN)
        .output()
        .await
        .unwrap();
    assert!(files.status.success(), "{files:?}");
    let files = String::from_utf8(files.stdout).unwrap();
    let mut lines = files.lines();
    assert!(lines.next().unwrap().starts_with("INDEX"));
    let first = lines.next().unwrap();
    assert!(first.trim_start().starts_with("0 "), "{files}");
    assert!(first.contains("2.0 MiB"), "{files}");
    d.sigterm();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn json_magnet_add_accepts_details_and_rejects_unsafe_urls() {
    let fixture = Fixture::new(256 * 1024, &[1024 * 1024], 27);
    let peer = seeder(&fixture, Faults::default()).await;
    let tracker = tracker(vec![peer]).await;
    let magnet = format!(
        "magnet:?xt=urn:btih:{}&tr={tracker}",
        fixture.info_hash.as_string()
    );
    let d = Daemon::start_with(&state_dir("details-json"), TOKEN, &["--no-state"]);
    let client = client();
    let add = |poster_url: &str| {
        client.post(format!("{}/api/v1/torrents", d.base)).bearer_auth(TOKEN)
            .header("content-type", "application/json")
            .body(serde_json::json!({"link": magnet, "title": "Display title", "category": "series", "poster_url": poster_url}).to_string())
    };
    let invalid = add("javascript:alert(1)").send().await.unwrap();
    assert_eq!(invalid.status(), 400);
    assert!(list(&d).await.is_empty());
    // The email Lampa adds to image addresses is not kept.
    let response = add("https://example.test/poster.png?email=me%40example.test")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 201, "{:?}", response.text().await);
    let added: serde_json::Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(added["title"], "Display title");
    assert_eq!(added["category"], "series");
    assert_eq!(added["poster_url"], "https://example.test/poster.png");
    assert_eq!(added["size_bytes"], fixture.data.len());
    assert_eq!(list(&d).await[0]["title"], "Display title");
    d.sigterm();
}

#[cfg(feature = "web-ui")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn settings_change_generated_links_and_persist_alongside_api_reference() {
    let state = state_dir("web-settings");
    let (fixture, body) = torrent(28).await;
    let options = [
        "--web-ui",
        "--web-ui-playback-origin",
        "https://default.example:8091",
    ];
    let d = Daemon::start_with(&state, TOKEN, &options);
    add(&d, &body).await;
    let client = seedpipe_engine::http_client()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let cookie = browser_cookie(&client, &d).await;
    let settings = format!("{}/ui/settings", d.base);
    let page = client
        .get(&settings)
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(page.contains("Network &amp; cache"));
    assert!(page.contains(r#"id="engine-settings""#));
    assert!(page.contains("https://default.example:8091"));
    assert!(page.contains("value=\"240\""));
    let submit = |body: &str, origin: &str| {
        client
            .post(&settings)
            .header("cookie", &cookie)
            .header("origin", origin)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body.to_owned())
    };
    assert!(page.contains(r#"name="prebuffer_secs""#));
    let params = "origin=https%3A%2F%2Fplayer.example%3A8443&ttl_minutes=35&prebuffer_secs=20";
    assert_eq!(
        submit(params, "https://example.invalid")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let saved = submit(params, &d.base)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(saved.contains("datastar-patch-elements"));
    assert!(saved.contains("Playback settings saved."));
    let rejected = submit(
        "origin=https%3A%2F%2Fbad.example%2Fpath&ttl_minutes=35",
        &d.base,
    )
    .send()
    .await
    .unwrap()
    .text()
    .await
    .unwrap();
    assert!(rejected.contains("no path, query, credentials or fragment"));
    let rejected = submit("origin=&ttl_minutes=721", &d.base)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(rejected.contains("between 1 and 720 minutes"));
    let rejected = submit("origin=&ttl_minutes=35&prebuffer_secs=61", &d.base)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(rejected.contains("Auto or between 0 and 60 seconds"));

    let engine = |body: &'static str| {
        client
            .post(format!("{}/ui/settings/engine", d.base))
            .header("cookie", &cookie)
            .header("origin", &d.base)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
    };
    let rejected = engine("cache_mib=8&dht=on")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(rejected.contains("between 16 and 4096 MiB"));
    let saved = engine("cache_mib=96&peers=&bt_port=&stall_timeout_secs=45&dht=on")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(saved.contains("Saved. Restart the engine to apply."));
    assert!(saved.contains("Saved · restart to apply"));

    let api = |method: reqwest::Method, path: &str| {
        client
            .request(method, format!("{}{path}", d.base))
            .header("authorization", format!("Bearer {TOKEN}"))
    };
    let view = api(reqwest::Method::GET, "/api/v1/settings")
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(view["saved"]["cache_mib"], 96);
    assert_eq!(view["saved"]["stall_timeout_secs"], 45);
    assert_eq!(view["restart_required"], true);
    assert_eq!(view["restart_supported"], true);
    assert_eq!(view["persisted"], true);
    // A form rendered before another client saved keeps that save: it changes
    // only what was edited in it.
    let other = api(reqwest::Method::PATCH, "/api/v1/settings")
        .json(&serde_json::json!({"upload_limit_kib": 64}))
        .send()
        .await
        .unwrap();
    assert_eq!(other.status(), 200);
    let saved = engine(
        "orig_cache_mib=96&cache_mib=128&orig_upload_limit_kib=&upload_limit_kib=\
         &orig_stall_timeout_secs=45&stall_timeout_secs=45&orig_dht=on&dht=on",
    )
    .send()
    .await
    .unwrap()
    .text()
    .await
    .unwrap();
    assert!(saved.contains("Saved."), "{saved}");
    assert!(saved.contains(r#"name="orig_upload_limit_kib" value="64""#));
    let view = api(reqwest::Method::GET, "/api/v1/settings")
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(view["saved"]["cache_mib"], 128, "{view}");
    assert_eq!(view["saved"]["upload_limit_kib"], 64, "{view}");
    assert_eq!(view["saved"]["stall_timeout_secs"], 45, "{view}");
    let rejected = api(reqwest::Method::PUT, "/api/v1/settings")
        .json(&serde_json::json!({"cache_mib": 8}))
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), 422);
    let rejected = api(reqwest::Method::PUT, "/api/v1/settings")
        .json(&serde_json::json!({"colour": "red"}))
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), 400);
    // Rate limits apply to the running engine as soon as they are saved.
    let limited = api(reqwest::Method::PUT, "/api/v1/settings")
        .json(&serde_json::json!({
            "cache_mib": 96,
            "stall_timeout_secs": 45,
            "download_limit_kib": 512,
            "upload_limit_kib": 64,
        }))
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(limited["running"]["download_limit_kib"], 512);
    assert_eq!(limited["running"]["upload_limit_kib"], 64);
    assert_eq!(limited["defaults"]["download_limit_kib"], 0);
    let rejected = api(reqwest::Method::PUT, "/api/v1/settings")
        .json(&serde_json::json!({"download_limit_kib": 8}))
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), 422);
    // The desktop daemon restarts its engine in place, as the TV app does: same
    // process, same address, the saved settings now running.
    let restart = api(reqwest::Method::POST, "/api/v1/restart")
        .send()
        .await
        .unwrap();
    assert_eq!(restart.status(), 202);
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        let view = match api(reqwest::Method::GET, "/api/v1/settings").send().await {
            Ok(response) if response.status() == 200 => {
                response.json::<serde_json::Value>().await.unwrap()
            }
            _ => serde_json::Value::Null,
        };
        if view["running"]["cache_mib"] == 96 {
            assert_eq!(view["running"]["stall_timeout_secs"], 45);
            assert_eq!(view["restart_required"], false);
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the engine did not restart: {view}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(list(&d).await.len(), 1, "the library survives the restart");
    let unauthenticated = client
        .get(format!("{}/api/v1/settings", d.base))
        .header("authorization", "Bearer wrong")
        .send()
        .await
        .unwrap();
    assert_eq!(unauthenticated.status(), 401);

    let link = client
        .post(format!(
            "{}/ui/torrents/{}/playback",
            d.base,
            fixture.info_hash.as_string()
        ))
        .header("cookie", &cookie)
        .header("origin", &d.base)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(link.contains("https://player.example:8443/playlist/"));
    assert!(link.contains("Expires in 35 minutes."));

    if cfg!(feature = "api-docs") {
        // The console's API reference is the standalone docs page, which needs
        // neither a session nor the token.
        let moved = client
            .get(format!("{}/ui/api", d.base))
            .header("cookie", &cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(moved.status(), 303);
        assert_eq!(moved.headers()["location"], "/api/docs");
        let api = client
            .get(format!("{}/api/docs", d.base))
            .send()
            .await
            .unwrap();
        assert_eq!(api.status(), 200);
        assert!(
            api.headers()["content-security-policy"]
                .to_str()
                .unwrap()
                .starts_with("default-src 'none'; script-src 'self' 'unsafe-eval';")
        );
        let api = api.text().await.unwrap();
        assert!(api.contains(r#"data-method="POST" data-path="/api/v1/torrents""#));
        assert!(api.contains("<form data-try "));
        assert!(api.contains("Register a torrent"));
        assert!(api.contains("multipart/form-data"));
        assert!(api.contains("/stream/&#123;ih}/&#123;file}"));
        assert!(api.contains("schema-TorrentDetails"));
    }
    let url = format!("{}/ui/api/openapi.yaml", d.base);
    // Signed out, console routes go to sign-in.
    assert_eq!(client.get(&url).send().await.unwrap().status(), 303);
    let spec = client
        .get(url)
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(
        spec.headers()["content-type"],
        "application/yaml; charset=utf-8"
    );
    assert_eq!(
        spec.text().await.unwrap(),
        include_str!("../../../docs/openapi.yaml")
    );
    d.sigterm();

    let d = Daemon::start_with(&state, TOKEN, &options);
    let cookie = browser_cookie(&client, &d).await;
    let page = client
        .get(format!("{}/ui/settings", d.base))
        .header("cookie", cookie)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(page.contains("value=\"https://player.example:8443\""));
    assert!(page.contains("value=\"35\""));
    assert!(page.contains(r#"<option value="20" selected>20 s</option>"#));
    assert!(page.contains(r#"name="cache_mib" class="grow" type="number""#));
    assert!(
        page.contains("Running: 96.0 MiB<"),
        "saved cache applies after restart"
    );
    assert!(page.contains("Running: 45 seconds<"));
    let status = client
        .get(format!("{}/api/v1/status", d.base))
        .header("authorization", format!("Bearer {TOKEN}"))
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(status["cache"]["configured_bytes"], 96 << 20);
    d.sigterm();
}

/// `seedpipe pair` gets a one-time code from the daemon; the console takes it
/// once in place of the token, and the API redeems a fresh one for the token.
#[cfg(feature = "web-ui")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pair_command_codes_sign_in_once() {
    let state = state_dir("pair");
    let d = Daemon::start_with(&state, TOKEN, &["--web-ui"]);
    let client = seedpipe_engine::http_client()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let pair = || async {
        let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_seedpipe"))
            .args(["pair", "--server", &d.base, "--console-url", &d.base])
            .env("SEEDPIPE_TOKEN", TOKEN)
            .output()
            .await
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = String::from_utf8(out.stdout).unwrap();
        // "... open http://127.0.0.1:PORT/ui and type the code XXXX-XXXX (one use, 5 minutes)."
        assert!(
            text.contains(&format!("open {}/ui and type the code ", d.base)),
            "{text}"
        );
        let code = text.split("the code ").nth(1).unwrap()[..9].to_owned();
        assert_eq!(code.as_bytes()[4], b'-', "{text}");
        code
    };
    let redeem = |code: String| {
        client
            .post(format!("{}/ui/pair", d.base))
            .header("origin", &d.base)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(format!("code={code}"))
            .send()
    };
    let code = pair().await;
    let signed_in = redeem(code.clone()).await.unwrap();
    assert_eq!(signed_in.status(), 303);
    let cookie = signed_in.headers()["set-cookie"].to_str().unwrap();
    let cookie = cookie.split(';').next().unwrap().to_owned();
    let page = client
        .get(format!("{}/ui", d.base))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!page.contains(r#"action="/ui/session""#), "signed in");
    assert_eq!(redeem(code).await.unwrap().status(), 401, "used up");

    let code = pair().await;
    let token = client
        .post(format!("{}/api/v1/pairing/redeem", d.base))
        .json(&serde_json::json!({ "code": code }))
        .send()
        .await
        .unwrap();
    assert_eq!(token.status(), 200);
    let token: serde_json::Value = token.json().await.unwrap();
    assert_eq!(token["token"], TOKEN);
    d.sigterm();
}

#[cfg(feature = "web-ui")]
async fn browser_cookie(client: &reqwest::Client, d: &Daemon) -> String {
    let login = client
        .post(format!("{}/ui/session", d.base))
        .header("origin", &d.base)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(format!("token={TOKEN}"))
        .send()
        .await
        .unwrap();
    assert_eq!(login.status(), 303);
    login.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn existing_torrent_edits_merge_and_survive_restart_without_loading() {
    let state = state_dir("edit-details");
    let (fixture, body) = torrent(29).await;
    let hash = fixture.info_hash.as_string();
    let d = Daemon::start(&state, TOKEN);
    add(&d, &body).await;
    let client = client();
    let endpoint = format!("{}/api/v1/torrents/{hash}", d.base);
    let patch = |body: &'static str| {
        client
            .patch(&endpoint)
            .bearer_auth(TOKEN)
            .json_body(body)
            .send()
    };
    let (category, artwork) = tokio::join!(
        patch(r#"{"category":"movie"}"#),
        patch(
            r#"{"title":"New title","original_title":"Original title","poster_url":"https://example.test/poster.jpg","description_url":"https://example.test/about"}"#
        ),
    );
    assert_eq!(category.unwrap().status(), 200);
    assert_eq!(artwork.unwrap().status(), 200);
    let invalid = patch(r#"{"title":"Should not change","poster_url":"javascript:alert(1)"}"#)
        .await
        .unwrap();
    assert_eq!(invalid.status(), 400);
    let cleared = patch(r#"{"poster_url":null}"#).await.unwrap();
    assert_eq!(cleared.status(), 200);
    let summary: serde_json::Value = serde_json::from_str(&cleared.text().await.unwrap()).unwrap();
    assert_eq!(summary["title"], "New title");
    assert_eq!(summary["category"], "movie");
    assert!(summary.get("poster_url").is_none());
    assert_eq!(summary["description_url"], "https://example.test/about");
    d.sigterm();

    let d = Daemon::start(&state, TOKEN);
    let result = tokio::process::Command::new(env!("CARGO_BIN_EXE_seedpipe"))
        .envs(isolated::env())
        .args([
            "edit",
            &hash,
            "--category",
            "series",
            "--title",
            "",
            "--server",
            &d.base,
        ])
        .env("SEEDPIPE_TOKEN", TOKEN)
        .output()
        .await
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let edited: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(edited["loaded"], false);
    assert_eq!(edited["category"], "series");
    assert!(edited.get("title").is_none());
    assert_eq!(edited["original_title"], "Original title");
    d.sigterm();

    let d = Daemon::start(&state, TOKEN);
    let stored = list(&d).await;
    assert_eq!(stored[0]["category"], "series");
    assert_eq!(stored[0]["loaded"], false);
    assert_eq!(stored[0]["original_title"], "Original title");
    d.sigterm();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn player_resume_positions_survive_restart_and_clear() {
    let state = state_dir("resume-times");
    let (fixture, body) = torrent(31).await;
    let hash = fixture.info_hash.as_string();
    let d = Daemon::start(&state, TOKEN);
    add(&d, &body).await;
    let client = client();
    let resume = format!("{}/api/v1/torrents/{hash}/files/0/resume", d.base);
    let put = |body: &'static str| {
        client
            .put(&resume)
            .bearer_auth(TOKEN)
            .json_body(body)
            .send()
    };
    let files = |base: String| {
        let client = client.clone();
        let hash = hash.clone();
        async move {
            client
                .get(format!("{base}/api/v1/torrents/{hash}/files"))
                .bearer_auth(TOKEN)
                .send()
                .await
                .unwrap()
                .json::<serde_json::Value>()
                .await
                .unwrap()[0]
                .clone()
        }
    };
    assert_eq!(
        put(r#"{"position_ms":"soon"}"#).await.unwrap().status(),
        400
    );
    assert_eq!(
        put(r#"{"position_ms":1,"duration_ms":0}"#)
            .await
            .unwrap()
            .status(),
        400
    );
    let missing = client
        .put(format!("{}/api/v1/torrents/{hash}/files/9/resume", d.base))
        .bearer_auth(TOKEN)
        .json_body(r#"{"position_ms":1}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 404);
    let saved = put(r#"{"position_ms":754000,"duration_ms":3600000}"#)
        .await
        .unwrap();
    assert_eq!(saved.status(), 204);
    let file = files(d.base.clone()).await;
    assert_eq!(file["resume_position_ms"], 754_000);
    assert_eq!(file["resume_duration_ms"], 3_600_000);
    d.sigterm();

    let d = Daemon::start(&state, TOKEN);
    let resume = format!("{}/api/v1/torrents/{hash}/files/0/resume", d.base);
    let file = files(d.base.clone()).await;
    assert_eq!(file["resume_position_ms"], 754_000, "kept across restarts");
    // Stopping within the last minute counts as finished: the mark goes away.
    let finished = client
        .put(&resume)
        .bearer_auth(TOKEN)
        .json_body(r#"{"position_ms":3570000,"duration_ms":3600000}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(finished.status(), 204);
    assert!(
        files(d.base.clone())
            .await
            .get("resume_position_ms")
            .is_none()
    );
    client
        .put(&resume)
        .bearer_auth(TOKEN)
        .json_body(r#"{"position_ms":60000}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(files(d.base.clone()).await["resume_position_ms"], 60_000);
    let cleared = client
        .delete(&resume)
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(cleared.status(), 204);
    let file = files(d.base.clone()).await;
    assert!(file.get("resume_position_ms").is_none());
    assert!(file.get("resume_offset").is_none());

    // `seedpipe resume` lists it (Continue watching); `resume clear` forgets it.
    let saved = client
        .put(&resume)
        .bearer_auth(TOKEN)
        .json_body(r#"{"position_ms":125000,"duration_ms":3600000}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(saved.status(), 204);
    let cli = |args: &[&str]| {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_seedpipe"));
        command.envs(isolated::env());
        command
            .arg("resume")
            .args(args)
            .args(["--server", &d.base])
            .env("SEEDPIPE_TOKEN", TOKEN);
        async move {
            let out = command.output().await.unwrap();
            assert!(out.status.success(), "{out:?}");
            String::from_utf8(out.stdout).unwrap()
        }
    };
    let table = cli(&[]).await;
    let mut lines = table.lines();
    assert!(lines.next().unwrap().starts_with("INFO HASH"), "{table}");
    let row = lines.next().unwrap();
    assert!(
        row.starts_with(&hash) && row.contains("2:05 / 1:00:00"),
        "{table}"
    );
    let json: serde_json::Value =
        serde_json::from_str(&cli(&["--json", "--limit", "5"]).await).unwrap();
    assert_eq!(json[0]["info_hash"], hash.as_str());
    assert_eq!(json[0]["resume_position_ms"], 125_000);
    let mut clear = tokio::process::Command::new(env!("CARGO_BIN_EXE_seedpipe"));
    clear.envs(isolated::env());
    clear
        .args(["resume", "clear", &hash, "0", "--server", &d.base])
        .env("SEEDPIPE_TOKEN", TOKEN);
    let cleared = clear.output().await.unwrap();
    assert!(cleared.status.success(), "{cleared:?}");
    assert_eq!(cli(&[]).await, "Nothing to continue watching.\n");
    d.sigterm();
}

/// This machine's address on its network (the source address for a route off
/// the host), or `None` without one: no packet is sent.
fn lan_address() -> Option<std::net::IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

/// The daemon's port and a base URL that reaches it from a non-loopback address.
fn lan_base(d: &Daemon, ip: std::net::IpAddr) -> String {
    let port = d.base.rsplit(':').next().unwrap();
    format!("http://{ip}:{port}")
}

/// Whether `base` answers `/healthz` (a host firewall can hold up or drop the
/// first connections to a freshly built binary on its network address).
async fn reachable(client: &reqwest::Client, base: &str) -> bool {
    for _ in 0..3 {
        let probe = client
            .get(format!("{base}/healthz"))
            .timeout(Duration::from_secs(5))
            .send()
            .await;
        if probe.is_ok_and(|response| response.status() == 200) {
            return true;
        }
    }
    false
}

async fn status_of(request: reqwest::RequestBuilder) -> (u16, String) {
    let response = request.send().await.unwrap();
    let status = response.status().as_u16();
    (status, response.text().await.unwrap())
}

/// `--cors-origin '*'` lets any web page read answers, so it needs a token.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cors_for_any_origin_without_a_token_refuses_to_start() {
    let output = Command::new(env!("CARGO_BIN_EXE_seedpipe"))
        .envs(isolated::env())
        .args([
            "serve",
            "--listen",
            "127.0.0.1:0",
            "--no-dht",
            "--no-upnp",
            "--no-state",
            "--cors-origin",
            "*",
        ])
        .env_remove("SEEDPIPE_TOKEN")
        .env_remove("SEEDPIPE_CONFIG")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty(), "no listener was announced");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("--cors-origin '*' requires a token"),
        "{stderr}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lan_control_without_a_token_refuses_to_start() {
    let output = Command::new(env!("CARGO_BIN_EXE_seedpipe"))
        .envs(isolated::env())
        .args([
            "serve",
            "--listen",
            "127.0.0.1:0",
            "--no-dht",
            "--no-upnp",
            "--no-state",
            "--lan-control",
        ])
        .env_remove("SEEDPIPE_TOKEN")
        .env_remove("SEEDPIPE_CONFIG")
        .env_remove("SEEDPIPE_LAN_CONTROL")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty(), "no listener was announced");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("--lan-control requires a token"),
        "{stderr}"
    );
    // The environment variable and the config key mean the same.
    let config = state_dir("lan-control-config");
    std::fs::create_dir_all(&config).unwrap();
    let path = config.join("config.json");
    std::fs::write(&path, r#"{"lan_control": true, "no_state": true}"#).unwrap();
    for (env, config) in [(Some("1"), None), (None, Some(&path))] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_seedpipe"));
        command.envs(isolated::env());
        command
            .args([
                "serve",
                "--listen",
                "127.0.0.1:0",
                "--no-dht",
                "--no-upnp",
                "--no-state",
            ])
            .env_remove("SEEDPIPE_TOKEN")
            .env_remove("SEEDPIPE_CONFIG")
            .env_remove("SEEDPIPE_LAN_CONTROL");
        if let Some(value) = env {
            command.env("SEEDPIPE_LAN_CONTROL", value);
        }
        if let Some(path) = config {
            command.arg("--config").arg(path);
        }
        let output = command.output().unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("--lan-control requires a token"));
    }
    // The command line and the environment turn the config file's LAN control
    // off again, so the same tokenless server starts.
    for (env, flag) in [
        (Some("0"), None),
        (Some("1"), Some("--no-lan-control")),
        (None, Some("--lan-control=false")),
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_seedpipe"));
        command.envs(isolated::env());
        command
            .args([
                "serve",
                "--listen",
                "127.0.0.1:0",
                "--no-dht",
                "--no-upnp",
                "--no-state",
            ])
            .arg("--config")
            .arg(&path)
            .args(flag)
            .env_remove("SEEDPIPE_TOKEN")
            .env_remove("SEEDPIPE_CONFIG")
            .env_remove("SEEDPIPE_LAN_CONTROL")
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(value) = env {
            command.env("SEEDPIPE_LAN_CONTROL", value);
        }
        let mut child = command.spawn().unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let _ = child.kill();
        let _ = child.wait();
        assert!(line.starts_with("http://"), "{env:?} {flag:?}: {line:?}");
    }
}

/// With --lan-control, a client on another address manages the daemon over
/// plain HTTP with the token in a header; without it, management stays
/// loopback-only (403 local-control-only).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lan_control_admits_lan_clients_with_the_token() {
    let Some(ip) = lan_address() else {
        eprintln!("skipped: this host has no network address");
        return;
    };
    let client = client();
    let torrents = |base: &str| format!("{base}/api/v1/torrents");

    let d = Daemon::start_on(&state_dir("no-lan"), TOKEN, "0.0.0.0:0", &["--no-state"]);
    let lan = lan_base(&d, ip);
    if !reachable(&client, &lan).await {
        eprintln!("skipped: {lan} is not reachable from this host");
        return;
    }
    let (status, body) = status_of(client.get(torrents(&lan)).bearer_auth(TOKEN)).await;
    assert_eq!(status, 403, "{body}");
    assert!(body.contains("local-control-only"), "{body}");
    d.sigterm();

    let d = Daemon::start_on(
        &state_dir("lan"),
        TOKEN,
        "0.0.0.0:0",
        &["--no-state", "--lan-control"],
    );
    let lan = lan_base(&d, ip);
    assert!(reachable(&client, &lan).await, "{lan}");
    let (status, body) = status_of(client.get(torrents(&lan)).bearer_auth(TOKEN)).await;
    assert_eq!((status, body.as_str()), (200, "[]"));
    let (status, _) = status_of(client.get(torrents(&lan)).header("x-seedpipe-token", TOKEN)).await;
    assert_eq!(status, 200);
    let (status, _) = status_of(client.get(torrents(&lan))).await;
    assert_eq!(status, 401);
    let (status, _) = status_of(client.get(format!("{}?token={TOKEN}", torrents(&lan)))).await;
    assert_eq!(status, 401, "query tokens are refused");
    // A wrong token holds this client up for about a second.
    let (status, _) = status_of(client.get(torrents(&lan)).bearer_auth("wrong-token")).await;
    assert_eq!(status, 401);
    let (status, _) = status_of(client.get(torrents(&lan)).bearer_auth(TOKEN)).await;
    assert_eq!(status, 429);
    // Loopback is unaffected.
    assert!(list(&d).await.is_empty());
    d.sigterm();
}

#[cfg(feature = "web-ui")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_web_ui_overrides_the_config_file() {
    let state = state_dir("no-web-ui");
    std::fs::create_dir_all(&state).unwrap();
    let config = state.join("config.json");
    std::fs::write(&config, r#"{"web_ui": true, "no_state": true}"#).unwrap();
    let config = config.to_str().unwrap();
    let client = client();
    let d = Daemon::start_with(&state, TOKEN, &["--config", config]);
    let (status, _) = status_of(client.get(format!("{}/ui", d.base))).await;
    assert_eq!(status, 200, "the config file turns the console on");
    d.sigterm();
    let d = Daemon::start_with(&state, TOKEN, &["--config", config, "--no-web-ui"]);
    for path in ["/ui", "/ui/", "/ui/assets/app.css", "/ui/api"] {
        let (status, _) = status_of(client.get(format!("{}{path}", d.base))).await;
        assert_eq!(status, 404, "{path}");
    }
    // The API, its docs page, playback and metrics stay.
    assert!(list(&d).await.is_empty());
    let (status, _) = status_of(client.get(format!("{}/api/docs", d.base))).await;
    let docs = if cfg!(feature = "api-docs") { 200 } else { 404 };
    assert_eq!(status, docs, "the docs page works without the console");
    let (status, _) = status_of(client.get(format!("{}/metrics", d.base)).bearer_auth(TOKEN)).await;
    assert_eq!(status, 200);
    d.sigterm();
}
