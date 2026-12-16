//! `stream --prebuffer` waits for the buffer before starting the player, and
//! `playback --prebuffer` prints the URL only once the daemon holds it.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod isolated;

#[path = "../../../crates/engine/tests/support/mod.rs"]
mod support;

use std::{
    io::{BufRead, BufReader},
    net::SocketAddr,
    process::{Command, Stdio},
    time::Duration,
};

use support::{Faults, Fixture, seeder};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const TOKEN: &str = "prebuffer-test-token";

/// A tracker that always answers with `peers`.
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

fn torrent_bytes(fx: &Fixture, announce: Option<&str>) -> Vec<u8> {
    let mut t = match announce {
        Some(url) => format!("d8:announce{}:{url}4:info", url.len()).into_bytes(),
        None => b"d4:info".to_vec(),
    };
    t.extend_from_slice(&fx.meta_info);
    t.push(b'e');
    t
}

/// A `--exec` command that exits with an error at once on every platform: this
/// seedpipe, quoted in case its path has spaces, with an unknown option.
fn failing_player() -> String {
    format!(
        "\"{}\" --no-such-option {{url}}",
        env!("CARGO_BIN_EXE_seedpipe")
    )
}

fn temp_path(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("seedpipe-prebuffer-{}-{name}", std::process::id()))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stream_buffers_before_starting_the_player() {
    let fx = Fixture::new(256 * 1024, &[3 * 1024 * 1024 + 7], 41);
    let peer = seeder(&fx, Faults::default()).await;
    let file = temp_path("stream.torrent");
    std::fs::write(&file, torrent_bytes(&fx, None)).unwrap();
    let out = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_seedpipe"))
            .envs(isolated::env())
            .arg("stream")
            .arg(&file)
            .args([
                "--listen",
                "127.0.0.1:0",
                "--no-dht",
                "--no-upnp",
                "--file",
                "0",
            ])
            .args(["--peer", &peer.to_string(), "--prebuffer", "5"])
            // The "player" fails at once, which ends the stream (one that
            // succeeds at once is a launcher, and the stream would outlive it).
            .args(["--exec", &failing_player()])
            .env_remove("SEEDPIPE_TOKEN")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stream failed: {stderr}");
    assert!(
        String::from_utf8_lossy(&out.stdout).starts_with("http://127.0.0.1:"),
        "url first"
    );
    assert!(stderr.contains("buffering 100% ("), "stderr: {stderr}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn playback_prints_the_url_once_buffered() {
    let fx = Fixture::new(256 * 1024, &[3 * 1024 * 1024 + 7], 42);
    let url = tracker(vec![seeder(&fx, Faults::default()).await]).await;
    let mut child = Command::new(env!("CARGO_BIN_EXE_seedpipe"))
        .envs(isolated::env())
        .args(["serve", "--listen", "127.0.0.1:0", "--no-dht", "--no-upnp"])
        .arg("--no-state")
        .env("SEEDPIPE_TOKEN", TOKEN)
        .env_remove("SEEDPIPE_CONFIG")
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let base = line.trim().to_owned();
    assert!(
        base.starts_with("http://"),
        "unexpected first line {line:?}"
    );

    let client = seedpipe_engine::http_client()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();
    let added = client
        .post(format!("{base}/api/v1/torrents"))
        .bearer_auth(TOKEN)
        .header("content-type", "application/x-bittorrent")
        .body(torrent_bytes(&fx, Some(&url)))
        .send()
        .await
        .unwrap();
    assert_eq!(added.status(), 201);
    let ih = fx.info_hash.as_string();

    let run = |extra: &'static [&'static str]| {
        let (base, ih) = (base.clone(), ih.clone());
        tokio::task::spawn_blocking(move || {
            Command::new(env!("CARGO_BIN_EXE_seedpipe"))
                .envs(isolated::env())
                .args(["playback", &ih, "--server", &base])
                .args(extra)
                .env("SEEDPIPE_TOKEN", TOKEN)
                .output()
                .unwrap()
        })
    };
    // --prebuffer needs a file.
    let out = run(&["--prebuffer", "5"]).await.unwrap();
    assert!(!out.status.success());

    let out = run(&["--file", "0", "--prebuffer", "5"]).await.unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "playback failed: {stderr}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.trim().starts_with(&format!("{base}/stream/")),
        "stdout: {stdout}"
    );
    assert!(stderr.contains("buffering 100% ("), "stderr: {stderr}");

    // The session is visible to the status API until its lease runs out.
    let status = client
        .get(format!("{base}/api/v1/torrents/{ih}/files/0/prebuffer"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(status.status(), 200);
    let _ = child.kill();
    let _ = child.wait();
}

/// A fake daemon: answers each request with `respond(method, path, nth call of
/// that method+path)` as `(status, extra headers, body)` and logs `METHOD path`
/// (and a prebuffer POST's body as `BODY {json}`).
async fn fake_daemon(
    respond: fn(&str, &str, usize) -> (u16, &'static str, String),
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen = log.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            let log = log.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                // Read the head, then the body by Content-Length.
                let head_end = loop {
                    let Ok(n) = s.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                let len = head
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())?
                    })
                    .unwrap_or(0);
                while buf.len() < head_end + len {
                    let Ok(n) = s.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let mut parts = head.split_whitespace();
                let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
                let key = format!("{method} {path}");
                if method == "POST" && path.ends_with("/prebuffer") {
                    let json = head
                        .to_ascii_lowercase()
                        .contains("content-type: application/json");
                    let body = String::from_utf8_lossy(&buf[head_end..]).to_string();
                    assert!(
                        json && body.contains("\"seconds\""),
                        "prebuffer POST: {head}{body}"
                    );
                    log.lock().unwrap().push(format!("BODY {body}"));
                }
                let nth = {
                    let mut log = log.lock().unwrap();
                    let nth = log.iter().filter(|k| **k == key).count();
                    log.push(key);
                    nth
                };
                let (status, extra, body) = respond(method, path, nth);
                let msg = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(msg.as_bytes()).await;
            });
        }
    });
    (base, seen)
}

const FAKE_IH: &str = "0123456789abcdef0123456789abcdef01234567";

fn prebuffer_json(ready: bool) -> String {
    format!(
        r#"{{"file_index":0,"start_bytes":0,"ready_bytes":{r},"target_bytes":100,"percent":{r},"ready":{ready},"health":"unknown","needed_bytes_per_sec":null,"download_bytes_per_sec":0,"eta_ms":null}}"#,
        r = if ready { 100 } else { 0 }
    )
}

fn playback_answer(method: &str, path: &str) -> Option<(u16, &'static str, String)> {
    (method == "POST" && path.ends_with("/playback"))
        .then(|| (200, "", format!(r#"{{"path":"/stream/{FAKE_IH}/0"}}"#)))
}

async fn run_playback(base: &str) -> std::process::Output {
    run_playback_with(base, "5").await
}

async fn run_playback_with(base: &str, prebuffer: &str) -> std::process::Output {
    let base = base.to_owned();
    let prebuffer = prebuffer.to_owned();
    tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_seedpipe"))
            .envs(isolated::env())
            .args(["playback", FAKE_IH, "--server", &base, "--file", "0"])
            .args(["--prebuffer", &prebuffer])
            .env("SEEDPIPE_TOKEN", TOKEN)
            .env_remove("SEEDPIPE_CONFIG")
            .output()
            .unwrap()
    })
    .await
    .unwrap()
}

/// Buffering failing mid-way still prints the link (exit 0) and cancels the session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn playback_prints_the_link_when_buffering_fails() {
    let (base, log) = fake_daemon(|method, path, _| {
        playback_answer(method, path).unwrap_or(match method {
            "POST" => (200, "", prebuffer_json(false)),
            "GET" => (500, "", r#"{"detail":"boom"}"#.into()),
            _ => (204, "", String::new()),
        })
    })
    .await;
    let out = run_playback(&base).await;
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "playback failed: {stderr}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("{base}/stream/{FAKE_IH}/0")
    );
    assert!(
        stderr.contains("buffering unavailable: ")
            && stderr.contains("boom; printing the link anyway"),
        "stderr: {stderr}"
    );
    let log = log.lock().unwrap();
    assert!(
        log.iter()
            .any(|k| k.starts_with("DELETE ") && k.ends_with("/files/0/prebuffer")),
        "no DELETE: {log:?}"
    );
}

/// A daemon without the endpoint (404 on POST): the link still prints, nothing to cancel.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn playback_prints_the_link_on_an_older_daemon() {
    let (base, log) = fake_daemon(|method, path, _| {
        playback_answer(method, path).unwrap_or((404, "", r#"{"detail":"not found"}"#.into()))
    })
    .await;
    let out = run_playback(&base).await;
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "playback failed: {stderr}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("/stream/"));
    assert!(stderr.contains("buffering unavailable"), "stderr: {stderr}");
    assert!(!log.lock().unwrap().iter().any(|k| k.starts_with("DELETE ")));
}

/// `--prebuffer auto` asks the daemon for Auto and shows the seconds it chose.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn playback_asks_for_auto() {
    let (base, log) = fake_daemon(|method, path, _| {
        playback_answer(method, path).unwrap_or(match method {
            "POST" => (
                200,
                "",
                prebuffer_json(true).replace('}', r#","auto":true,"seconds":12.3}"#),
            ),
            _ => (204, "", String::new()),
        })
    })
    .await;
    let out = run_playback_with(&base, "AUTO").await;
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "playback failed: {stderr}");
    assert!(
        stderr.contains("buffering 100% (Auto: 12 s, "),
        "stderr: {stderr}"
    );
    let log = log.lock().unwrap();
    assert!(
        log.iter().any(|k| k == r#"BODY {"seconds":"auto"}"#),
        "{log:?}"
    );
}

/// `503` with `Retry-After` is retried rather than given up on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn playback_retries_503_with_retry_after() {
    let (base, log) = fake_daemon(|method, path, nth| {
        playback_answer(method, path).unwrap_or(match (method, nth) {
            ("POST", 0 | 1) => (503, "Retry-After: 0\r\n", r#"{"detail":"busy"}"#.into()),
            ("POST", _) => (200, "", prebuffer_json(true)),
            _ => (204, "", String::new()),
        })
    })
    .await;
    let out = run_playback(&base).await;
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "playback failed: {stderr}");
    assert!(!stderr.contains("unavailable"), "stderr: {stderr}");
    assert!(stderr.contains("buffering 100% ("), "stderr: {stderr}");
    let posts = log
        .lock()
        .unwrap()
        .iter()
        .filter(|k| k.starts_with("POST ") && k.ends_with("/prebuffer"))
        .count();
    assert_eq!(posts, 3);
}

/// Spawn `stream` on a torrent nobody seeds, so buffering never finishes, and
/// collect stderr lines until `want` all appear (or time out).
async fn stream_without_peers(
    name: &str,
    extra: &'static [&'static str],
    want: &'static [&'static str],
) -> (String, String) {
    let fx = Fixture::new(256 * 1024, &[3 * 1024 * 1024 + 7], 43);
    let file = temp_path(name);
    std::fs::write(&file, torrent_bytes(&fx, None)).unwrap();
    tokio::task::spawn_blocking(move || {
        let mut child = Command::new(env!("CARGO_BIN_EXE_seedpipe"))
            .envs(isolated::env())
            .arg("stream")
            .arg(&file)
            .args([
                "--listen",
                "127.0.0.1:0",
                "--no-dht",
                "--no-upnp",
                "--file",
                "0",
            ])
            .args(["--prebuffer", "5", "--exec", "true"])
            .args(extra)
            .env_remove("SEEDPIPE_TOKEN")
            .env_remove("RUST_LOG")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdout = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut stdout)
            .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let err = child.stderr.take().unwrap();
        std::thread::spawn(move || {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                let _ = tx.send(line);
            }
        });
        let mut stderr = String::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(40);
        while !want.iter().all(|w| stderr.contains(w)) {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match rx.recv_timeout(left) {
                Ok(line) => {
                    stderr.push_str(&line);
                    stderr.push('\n');
                }
                Err(_) => break,
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(&file);
        (stdout, stderr)
    })
    .await
    .unwrap()
}

/// `--quiet --exec` says the player is held back, then that no data came.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quiet_exec_explains_the_wait() {
    const NOTICE: &str = "buffering before starting the player; Ctrl-C to stop";
    const HINT: &str = "still buffering: no data yet";
    let (stdout, stderr) =
        stream_without_peers("quiet.torrent", &["--quiet"], &[NOTICE, HINT]).await;
    assert!(stdout.starts_with("http://127.0.0.1:"), "stdout: {stdout}");
    assert!(
        stderr.contains(NOTICE) && stderr.contains(HINT),
        "stderr: {stderr}"
    );
    assert_eq!(stderr.matches(NOTICE).count(), 1, "stderr: {stderr}");
    assert!(
        !stderr.contains("buffering 0%"),
        "quiet shows no progress: {stderr}"
    );
}

/// Without a terminal, progress lines give way to the same notice and hint.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn piped_exec_explains_the_wait_without_progress_lines() {
    const NOTICE: &str = "buffering before starting the player; Ctrl-C to stop";
    const HINT: &str = "still buffering: no data yet";
    let (_, stderr) = stream_without_peers("piped.torrent", &[], &[NOTICE, HINT]).await;
    assert!(
        stderr.contains(NOTICE) && stderr.contains(HINT),
        "stderr: {stderr}"
    );
    assert!(
        !stderr.contains("buffering 0%"),
        "progress is for a terminal: {stderr}"
    );
}

/// `--print-url --exec` keeps stdout to the URL but says why the player waits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn print_url_exec_explains_the_wait() {
    const NOTICE: &str = "buffering before starting the player; Ctrl-C to stop";
    let (stdout, stderr) = stream_without_peers("print.torrent", &["--print-url"], &[NOTICE]).await;
    assert!(
        stdout.starts_with("http://127.0.0.1:") && stdout.ends_with('\n'),
        "stdout: {stdout}"
    );
    assert!(stderr.contains(NOTICE), "stderr: {stderr}");
}
