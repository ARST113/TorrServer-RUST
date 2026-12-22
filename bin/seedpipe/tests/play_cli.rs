//! `seedpipe play` and torrent selection by prefix or title, against a fake
//! daemon that records each request line and body.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod isolated;

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};

const HASH: &str = "cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd";

/// A one-piece single-file .torrent (piece hashes are not checked here).
const TORRENT: &str = "d4:infod6:lengthi16384e4:name6:x.webm12:piece lengthi16384e6:pieces20:\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0ee";

type Log = Arc<Mutex<Vec<(String, String)>>>;

/// Answers `respond("METHOD /path?query")` as `(status, body)` and logs each
/// request line with its body.
async fn fake_daemon(respond: fn(&str) -> (u16, String)) -> (String, Log) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let seen = log.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let head_end = loop {
                let n = socket.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    break None;
                }
                buf.extend_from_slice(&chunk[..n]);
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break Some(i + 4);
                }
            };
            let Some(head_end) = head_end else { continue };
            let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
            let length: usize = head
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse().ok())?
                })
                .unwrap_or(0);
            while buf.len() < head_end + length {
                let n = socket.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            let line = head.lines().next().unwrap_or_default();
            let request = line.rsplit_once(' ').map_or(line, |(r, _)| r).to_owned();
            let body = String::from_utf8_lossy(&buf[head_end..]).to_string();
            log.lock().unwrap().push((request.clone(), body));
            let (status, body) = respond(&request);
            let response = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
        }
    });
    (base, seen)
}

/// A series: E01 watched, E02 stopped at 30:00 (byte 500), E03 untouched.
fn series(request: &str) -> (u16, String) {
    let files = format!("GET /api/v1/torrents/{HASH}/files");
    match request {
        r if r.starts_with("GET /api/v1/torrents?") => (
            200,
            format!(
                r#"[{{"info_hash":"{HASH}","name":"Show.S01","title":"The Show","original_title":null}}]"#
            ),
        ),
        r if r == files => (
            200,
            r#"[
                {"index":0,"path":["Show","E01.mkv"],"bytes":1000,"stream":"/s","resume_offset":990,
                 "resume_at":10,"resume_finished":true,"resume_in_progress":false},
                {"index":1,"path":["Show","E02.mkv"],"bytes":1000,"stream":"/s","resume_offset":500,
                 "resume_position_ms":1800000,"resume_estimated":false,"resume_at":20,
                 "resume_finished":false,"resume_in_progress":true},
                {"index":2,"path":["Show","E03.mkv"],"bytes":1000,"stream":"/s"}
            ]"#
            .to_owned(),
        ),
        r if r.ends_with("/prebuffer") => (
            200,
            r#"{"ready_bytes":10,"target_bytes":10,"percent":100,"ready":true,"health":"ok","needed_bytes_per_sec":null,"download_bytes_per_sec":0}"#
                .to_owned(),
        ),
        r if r.ends_with("/playback") => (200, format!(r#"{{"path":"/stream/{HASH}/1/E02.mkv"}}"#)),
        r if r.starts_with("DELETE ") => (204, String::new()),
        "GET /file.torrent" => (200, TORRENT.to_owned()),
        "POST /api/v1/torrents" => (
            200,
            format!(r#"{{"info_hash":"{HASH}","name":"Show.S01","peers":0,"asleep":false}}"#),
        ),
        _ => (404, r#"{"detail":"not found"}"#.to_owned()),
    }
}

async fn seedpipe(args: &[&str]) -> std::process::Output {
    tokio::process::Command::new(env!("CARGO_BIN_EXE_seedpipe"))
        .envs(isolated::env())
        .args(args)
        .env_remove("SEEDPIPE_SERVER")
        .env_remove("SEEDPIPE_TOKEN")
        .env_remove("SEEDPIPE_CONFIG")
        .env_remove("SEEDPIPE_PLAYER")
        .output()
        .await
        .unwrap()
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn play_resumes_the_file_that_stopped_part_way() {
    let (server, seen) = fake_daemon(series).await;
    let out = seedpipe(&[
        "play",
        "show",
        "--server",
        &server,
        "--exec",
        "echo start={start}",
    ])
    .await;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(
        stdout.trim(),
        format!("start=1800 {server}/stream/{HASH}/1/E02.mkv"),
        "{stderr}"
    );
    assert!(
        stderr.contains("file 1 (Show/E02.mkv") && stderr.contains("resuming at 30:00"),
        "{stderr}"
    );
    let seen = seen.lock().unwrap().clone();
    assert!(
        seen[0].0.starts_with("GET /api/v1/torrents?q=show"),
        "{seen:?}"
    );
    let (_, body) = seen
        .iter()
        .find(|(r, _)| r.ends_with("/files/1/prebuffer"))
        .expect("buffered");
    assert!(
        body.contains(r#""start_bytes":500"#),
        "buffers from the mark: {body}"
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn play_start_over_and_known_players() {
    let (server, seen) = fake_daemon(series).await;
    // E02 stopped part-way, so starting over plays it again from its start.
    let out = seedpipe(&[
        "play",
        HASH,
        "--start-over",
        "--server",
        &server,
        "--exec",
        "echo {start}",
    ])
    .await;
    assert_eq!(
        String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .next(),
        Some("0")
    );
    let bodies = seen.lock().unwrap().clone();
    let (_, body) = bodies
        .iter()
        .find(|(r, _)| r.ends_with("/prebuffer"))
        .expect("buffered");
    assert!(!body.contains("start_bytes"), "{body}");
    assert!(
        !bodies.iter().any(|(r, _)| r.contains("?q=")),
        "a full hash needs no lookup"
    );
    assert!(
        bodies
            .iter()
            .any(|(r, _)| r.starts_with(&format!("POST /api/v1/torrents/{HASH}/files/1/"))),
        "the same file as without --start-over: {bodies:?}"
    );
    // A player named mpv gets --start; the program here is a copy of echo.
    let dir = tempfile::tempdir().unwrap();
    let mpv = dir.path().join("mpv");
    std::fs::write(&mpv, "#!/bin/sh\necho \"$@\"\n").unwrap();
    std::fs::set_permissions(&mpv, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let cmd = format!("{} --fs", mpv.display());
    let out = seedpipe(&[
        "play",
        "cdcd",
        "E02",
        "--prebuffer",
        "0",
        "--server",
        &server,
        "--exec",
        &cmd,
    ])
    .await;
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.starts_with("--start=1800 --fs http://"),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn play_without_a_player_prints_the_url_and_the_start() {
    let (server, _) = fake_daemon(series).await;
    let out = seedpipe(&[
        "play",
        "the show",
        "e02",
        "--prebuffer",
        "0",
        "--server",
        &server,
    ])
    .await;
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("{server}/stream/{HASH}/1/E02.mkv")
    );
    assert!(stderr.contains("--start=1800"), "{stderr}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn commands_take_a_hash_prefix_or_title() {
    let (server, seen) = fake_daemon(series).await;
    let out = seedpipe(&["rm", "cdcd", "--server", &server]).await;
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = seedpipe(&["rm", "nothing-like-it", "--server", &server]).await;
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("no registered torrent matches"));
    // rm takes no part of a title: "show" only lists the torrent it could mean.
    let out = seedpipe(&["rm", "show", "--server", &server]).await;
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains(HASH), "{stderr}");
    let out = seedpipe(&["files", "show", "--server", &server]).await;
    assert_eq!(out.status.code(), Some(0), "files does");
    // A base32 hash in lower case, as magnets often carry it, needs no lookup.
    let lookups = seen.lock().unwrap().len();
    let out = seedpipe(&[
        "files",
        "zxg43tonzxg43tonzxg43tonzxg43ton",
        "--server",
        &server,
    ])
    .await;
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !seen.lock().unwrap()[lookups..]
            .iter()
            .any(|(r, _)| r.contains("?q=")),
        "{:?}",
        seen.lock().unwrap()
    );
    let seen = seen.lock().unwrap().clone();
    assert!(
        seen.iter()
            .any(|(r, _)| *r == format!("DELETE /api/v1/torrents/{HASH}")),
        "{seen:?}"
    );
    assert_eq!(
        seen.iter().filter(|(r, _)| r.starts_with("DELETE")).count(),
        1,
        "{seen:?}"
    );
}

/// The per-user config file for a home directory at `home`.
fn default_config(home: &std::path::Path) -> std::path::PathBuf {
    let dir = if cfg!(target_os = "macos") {
        home.join("Library/Application Support/seedpipe")
    } else if cfg!(windows) {
        home.join("appdata").join("seedpipe")
    } else {
        home.join("xdg").join("seedpipe")
    };
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("config.json")
}

async fn seedpipe_at_home(home: &std::path::Path, args: &[&str]) -> std::process::Output {
    tokio::process::Command::new(env!("CARGO_BIN_EXE_seedpipe"))
        .envs(isolated::env())
        .args(args)
        .env_remove("SEEDPIPE_SERVER")
        .env_remove("SEEDPIPE_TOKEN")
        .env_remove("SEEDPIPE_CONFIG")
        .env_remove("SEEDPIPE_LISTEN")
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env("APPDATA", home.join("appdata"))
        .output()
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clients_find_the_daemon_through_the_config_file() {
    let (server, seen) = fake_daemon(series).await;
    let home = tempfile::tempdir().unwrap();
    let path = default_config(home.path());
    std::fs::write(
        &path,
        format!(r#"{{"client": {{"server": "{server}"}}, "cache": "32MiB"}}"#),
    )
    .unwrap();
    let out = seedpipe_at_home(home.path(), &["rm", "cdcd"]).await;
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .any(|(r, _)| r.starts_with("DELETE"))
    );
    let out = seedpipe_at_home(home.path(), &["config", "show", "--json"]).await;
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["config_file"]["found_by"], "default location");
    assert_eq!(report["client"]["server"]["source"], "config file (client)");
    assert_eq!(report["serve"]["cache"]["value"], "32MiB");
    // `config show` refuses the values serve refuses.
    for (file, why) in [
        (r#"{"cache":"1Foo"}"#, "foo"),
        (r#"{"cache_burst":"many"}"#, "many"),
        (r#"{"peers":0}"#, "peers"),
        (r#"{"stall_timeout":5}"#, "at least 11 seconds"),
        (r#"{"upload_limit":3}"#, "Upload limit"),
    ] {
        std::fs::write(&path, file).unwrap();
        let out = seedpipe_at_home(home.path(), &["config", "show"]).await;
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{file}: {stderr}");
        assert!(
            stderr.contains("config file") && stderr.contains(why),
            "{file}: {stderr}"
        );
    }
    // Null is unset, as for serve.
    std::fs::write(
        &path,
        r#"{"download_limit":null,"cache":null,"peers":null}"#,
    )
    .unwrap();
    let out = seedpipe_at_home(home.path(), &["config", "show", "--json"]).await;
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    for key in ["download_limit", "cache", "peers"] {
        assert_eq!(report["serve"][key]["source"], "default", "{key}: {report}");
    }
    // Only what is in effect counts: serve never uses a value the environment
    // replaces, and one there is checked too.
    let with_peers = async |peers: &str| {
        tokio::process::Command::new(env!("CARGO_BIN_EXE_seedpipe"))
            .args(["config", "show", "--config"])
            .arg(&path)
            .env("SEEDPIPE_PEERS", peers)
            .output()
            .await
            .unwrap()
    };
    std::fs::write(&path, r#"{"peers":0}"#).unwrap();
    let out = with_peers("80").await;
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    std::fs::write(&path, r#"{"peers":80}"#).unwrap();
    let out = with_peers("0").await;
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("SEEDPIPE_PEERS"), "{stderr}");
    // As are the other values serve reads from the environment.
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_seedpipe"))
        .args(["config", "show", "--config"])
        .arg(&path)
        .env("SEEDPIPE_PROFILE", "phone")
        .output()
        .await
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("SEEDPIPE_PROFILE") && stderr.contains("desktop, tv"),
        "{stderr}"
    );
    // A typo names the file instead of being ignored.
    std::fs::write(&path, r#"{"client": {"sever": "http://x"}}"#).unwrap();
    let out = seedpipe_at_home(home.path(), &["ls"]).await;
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains(&path.display().to_string()) && stderr.contains("sever"),
        "{stderr}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn add_takes_torrent_urls_and_base32_hashes() {
    let (server, seen) = fake_daemon(series).await;
    let url = format!("{server}/file.torrent");
    let out = seedpipe(&["add", &url, "--json", "--server", &server]).await;
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = seedpipe(&[
        "add",
        "Z7QRDHYSJCA4U4HXGBXTFYUSDFGIRQMV",
        "--json",
        "--server",
        &server,
    ])
    .await;
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = seedpipe(&[
        "add",
        &format!("{server}/missing.torrent"),
        "--server",
        &server,
    ])
    .await;
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("cannot fetch") && stderr.contains("404"),
        "{stderr}"
    );
    let seen = seen.lock().unwrap().clone();
    let posts: Vec<&String> = seen
        .iter()
        .filter(|(r, _)| r == "POST /api/v1/torrents")
        .map(|(_, b)| b)
        .collect();
    assert_eq!(posts.len(), 2, "{seen:?}");
    assert!(
        posts[0].starts_with("d4:info"),
        "the fetched bytes are uploaded: {}",
        posts[0]
    );
    assert!(
        posts[1].contains(r#""link":"cfe1119f124881ca70f7306f32e292194c88c195""#),
        "{}",
        posts[1]
    );
}

/// [`series`] from a daemon that takes `temporary`.
fn temporary_series(request: &str) -> (u16, String) {
    if request == "POST /api/v1/torrents" {
        let body = format!(
            r#"{{"info_hash":"{HASH}","name":"Show.S01","peers":0,"asleep":false,"temporary":true}}"#
        );
        return (201, body);
    }
    series(request)
}

/// What v1.3 answers to a form field it does not know.
fn old_daemon(request: &str) -> (u16, String) {
    if request == "POST /api/v1/torrents" {
        return (400, r#"{"detail":"expected a v1 magnet, info hash, http(s) link to a .torrent file, or torrent body"}"#.to_owned());
    }
    series(request)
}

/// A daemon that refuses the file itself.
fn bad_torrent(request: &str) -> (u16, String) {
    if request == "POST /api/v1/torrents" {
        return (400, r#"{"detail":"not valid metainfo"}"#.to_owned());
    }
    series(request)
}

/// `--temporary` reaches the daemon with a magnet and with a file, and a
/// torrent that is kept after all is reported, even with --quiet.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn temporary_sources_are_not_kept() {
    let magnet = format!("magnet:?xt=urn:btih:{HASH}");
    let (server, seen) = fake_daemon(temporary_series).await;
    let file = format!("{server}/file.torrent");
    for args in [
        ["play", &magnet, "--temporary", "--prebuffer=0"],
        ["play", HASH, "--temporary", "--prebuffer=0"],
        ["add", &file, "--temporary", "--human"],
    ] {
        let out = seedpipe(&[&args[..], &["--server", &server]].concat()).await;
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{stderr}");
        assert!(!stderr.contains("warning"), "{stderr}");
        assert_eq!(stdout.contains("(temporary)"), args[0] == "add", "{stdout}");
    }
    let posts: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(request, _)| request == "POST /api/v1/torrents")
        .map(|(_, body)| body.clone())
        .collect();
    assert_eq!(posts.len(), 3, "{posts:?}");
    for json in &posts[..2] {
        assert!(json.contains(r#""temporary":true"#), "{json}");
    }
    assert!(
        posts[2].contains("name=\"temporary\"\r\n\r\ntrue\r\n"),
        "{}",
        posts[2]
    );

    let (server, seen) = fake_daemon(series).await;
    let out = seedpipe(&["add", &magnet, "--temporary", "-q", "--server", &server]).await;
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(stderr.contains("stays in the library"), "{stderr}");
    // Nothing to add: refused before anything is asked of the daemon.
    let asked = seen.lock().unwrap().len();
    let out = seedpipe(&["play", "show", "--temporary", "--server", &server]).await;
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("--temporary needs a source"), "{stderr}");
    assert_eq!(seen.lock().unwrap().len(), asked);

    let (server, _) = fake_daemon(old_daemon).await;
    let file = format!("{server}/file.torrent");
    let out = seedpipe(&["add", &file, "--temporary", "--server", &server]).await;
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("up to 1.3"), "{stderr}");
    let (server, _) = fake_daemon(bad_torrent).await;
    let file = format!("{server}/file.torrent");
    let out = seedpipe(&["add", &file, "--temporary", "--server", &server]).await;
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("not valid metainfo"), "{stderr}");
    assert!(!stderr.contains("up to 1.3"), "{stderr}");
}

/// While its player runs, `play --temporary` keeps telling the daemon that the
/// torrent is in use; an ordinary play does not.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_running_player_holds_a_temporary_torrent() {
    let magnet = format!("magnet:?xt=urn:btih:{HASH}");
    for (flag, links) in [("--temporary", 2), ("--start-over", 1)] {
        let (server, seen) = fake_daemon(temporary_series).await;
        let args = ["play", &magnet, flag, "--prebuffer=0", "--server", &server];
        let out = seedpipe(&[&args[..], &["--exec", "sh -c 'sleep 1' {url}"]].concat()).await;
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{stderr}");
        let seen = seen.lock().unwrap();
        let asked = seen.iter().filter(|(r, _)| r.ends_with("/playback"));
        assert_eq!(asked.count(), links, "{flag}: {seen:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn info_reads_a_torrent_from_standard_input() {
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_seedpipe"))
        .envs(isolated::env())
        .args(["info", "-", "--json"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(TORRENT.as_bytes()).await.unwrap();
    drop(stdin);
    let out = child.wait_with_output().await.unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains(r#""name":"x.webm""#), "{stdout}");
    let out = seedpipe(&["info", "/nonexistent/a.torrent"]).await;
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot read /nonexistent/a.torrent"));
}

/// A daemon whose store failed and whose BitTorrent port could not be bound.
fn troubled(request: &str) -> (u16, String) {
    match request {
        "GET /api/v1/status" => (
            200,
            r#"{"network":{"bt_port":0,"bt_port_error":"address in use"},
                "persistence":{"enabled":false,"status":"error","error":"disk full"}}"#
                .to_owned(),
        ),
        "GET /metrics" => (
            200,
            "seedpipe_build_info{version=\"0.0.1\"} 1\nseedpipe_host_state_free_bytes 1048576\n"
                .to_owned(),
        ),
        _ => (404, String::new()),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn doctor_checks_the_daemon() {
    let (server, _) = fake_daemon(troubled).await;
    let home = tempfile::tempdir().unwrap();
    let out = seedpipe_at_home(home.path(), &["doctor", "--json", "--server", &server]).await;
    assert_eq!(
        out.status.code(),
        Some(1),
        "a failed store fails: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let check = |name: &str| {
        report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["area"] == "daemon" && c["check"] == name)
            .cloned()
            .unwrap_or_else(|| panic!("no {name} check: {report}"))
    };
    assert_eq!(check("reachable")["status"], "ok");
    assert_eq!(check("auth")["status"], "ok");
    assert_eq!(
        check("version")["status"],
        "warn",
        "0.0.1 is not this client's version"
    );
    assert_eq!(check("persistence")["status"], "fail");
    assert!(
        check("persistence")["detail"]
            .as_str()
            .unwrap()
            .contains("disk full")
    );
    assert_eq!(check("BitTorrent port")["status"], "warn");
    assert_eq!(
        check("disk")["status"],
        "warn",
        "1 MiB left for the daemon's state"
    );
    assert!(
        check("disk")["detail"]
            .as_str()
            .unwrap()
            .contains("1.0 MiB free")
    );
    assert!(
        report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["check"] == "state")
    );
    // A daemon that wants a token.
    let (server, _) = fake_daemon(|_| (401, r#"{"detail":"token required"}"#.to_owned())).await;
    let out = seedpipe_at_home(home.path(), &["doctor", "--server", &server]).await;
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{stdout}");
    assert!(stdout.contains("needs a token"), "{stdout}");
}
