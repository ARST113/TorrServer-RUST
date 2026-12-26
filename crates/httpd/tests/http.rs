//! HTTP integration against the real engine and loopback seeders (DESIGN §13.4).
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "../../engine/tests/support/mod.rs"]
mod support;

use std::{net::SocketAddr, sync::atomic::Ordering, time::Duration};

use seedpipe_engine::{AddOptions, Engine, EngineConfig, TorrentHandle};
use support::{Faults, Fixture, seeder, stalling_seeder};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

/// Long enough for a play's default 60 s metadata wait to end on a shorter
/// engine timeout.
const READ_TIMEOUT: Duration = Duration::from_secs(40);

struct Resp {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    /// The connection closed before Content-Length bytes arrived.
    truncated: bool,
}

impl Resp {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// One request on a fresh connection; reads until Content-Length or EOF.
async fn request(addr: SocketAddr, method: &str, path: &str, extra: &[(&str, &str)]) -> Resp {
    request_with_body(addr, method, path, extra, &[]).await
}

async fn request_with_body(
    addr: SocketAddr,
    method: &str,
    path: &str,
    extra: &[(&str, &str)],
    payload: &[u8],
) -> Resp {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n",
        payload.len()
    );
    for (k, v) in extra {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    s.write_all(payload).await.unwrap();
    let mut buf = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    let head_end = loop {
        let n = tokio::time::timeout(READ_TIMEOUT, s.read(&mut chunk))
            .await
            .expect("response timed out")
            .unwrap_or(0);
        assert!(n > 0, "connection closed before headers");
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(": "))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let mut body = buf[head_end..].to_vec();
    let want: Option<usize> = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .map(|(_, v)| v.parse().unwrap());
    let head_only = method == "HEAD";
    let mut truncated = false;
    if !head_only {
        while want.is_none_or(|w| body.len() < w) {
            let n = tokio::time::timeout(READ_TIMEOUT, s.read(&mut chunk))
                .await
                .expect("body timed out")
                .unwrap_or(0);
            if n == 0 {
                truncated = want.is_some_and(|w| body.len() < w);
                break;
            }
            body.extend_from_slice(&chunk[..n]);
        }
    }
    Resp {
        status,
        headers,
        body,
        truncated,
    }
}

async fn setup(fx: &Fixture) -> (Engine, TorrentHandle, SocketAddr) {
    let peers = vec![
        seeder(fx, Faults::default()).await,
        seeder(fx, Faults::default()).await,
    ];
    let eng = Engine::start(EngineConfig {
        cache_bytes: 32 << 20,
        hash_threads: Some(2),
        ..EngineConfig::default()
    })
    .await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers,
                ..AddOptions::default()
            },
        )
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let e = eng.clone();
    tokio::spawn(async move {
        let _ = seedpipe_httpd::serve(e, listener, std::future::pending()).await;
    });
    (eng, t, addr)
}

fn path(t: &TorrentHandle, f: u32) -> String {
    format!("/stream/{}/{f}/movie.mp4", t.info_hash().as_string())
}

#[tokio::test]
async fn control_api_lists_files_and_removes_a_torrent() {
    let fx = Fixture::new(64 * 1024, &[1024 * 1024, 4096], 91);
    let (eng, torrent, addr) = setup(&fx).await;
    let api = format!("/api/v1/torrents/{}", torrent.info_hash().as_string());
    let list = request(addr, "GET", "/api/v1/torrents", &[]).await;
    assert_eq!(list.status, 200);
    assert!(
        String::from_utf8(list.body)
            .unwrap()
            .contains(&torrent.info_hash().as_string())
    );
    let files = request(addr, "GET", &format!("{api}/files"), &[]).await;
    assert_eq!(files.status, 200);
    assert!(String::from_utf8(files.body).unwrap().contains("f1.bin"));
    assert_eq!(request(addr, "DELETE", &api, &[]).await.status, 204);
    assert_eq!(request(addr, "GET", &api, &[]).await.status, 404);
    assert_eq!(
        request(addr, "HEAD", &path(&torrent, 0), &[]).await.status,
        404
    );
    eng.shutdown().await;
}

#[tokio::test]
async fn stream_shortcut_only_redirects_registered_torrents() {
    let fx = Fixture::new(64 * 1024, &[1024 * 1024], 91);
    let (engine, torrent, addr) = setup(&fx).await;
    let hash = torrent.info_hash().as_string();
    let shortcut = format!("/stream?link={hash}");
    let redirect = request(addr, "GET", &shortcut, &[]).await;
    assert_eq!(redirect.status, 302);
    assert!(
        redirect
            .header("location")
            .unwrap()
            .starts_with(&format!("/stream/{hash}/0"))
    );
    engine.remove(&torrent.info_hash()).await.unwrap();
    let missing = request(addr, "GET", &shortcut, &[]).await;
    assert_eq!(missing.status, 404);
    assert!(engine.list().is_empty());
    engine.shutdown().await;
}

#[tokio::test]
async fn shortcuts_start_where_the_console_and_cli_do() {
    let named: Vec<(String, u64)> = [
        ("S01E01.mkv", 30_000u64),
        ("S01E02.mkv", 60_000),
        ("S01E03.mkv", 40_000),
        ("S01E01.sample.mkv", 5_000),
        ("notes.nfo", 300),
    ]
    .iter()
    .map(|(n, l)| (n.to_string(), *l))
    .collect();
    let fx = Fixture::named(16 * 1024, &named, 17);
    // A stored record, so watched marks can be kept.
    use seedpipe_engine::{MemStore, MetaStore, TorrentRecord};
    let store = std::sync::Arc::new(MemStore::default());
    store
        .save_meta(&TorrentRecord::from_meta(&fx.meta(), 1), &fx.meta_info)
        .unwrap();
    let engine = Engine::start_with_store(
        EngineConfig {
            dht: false,
            listen: None,
            ..EngineConfig::default()
        },
        store,
    )
    .await;
    assert_eq!(engine.restore().await.unwrap(), 1);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(seedpipe_httpd::serve(
        engine.clone(),
        listener,
        std::future::pending(),
    ));
    let hash = fx.info_hash.as_string();
    let starts = || async {
        let redirect = request(addr, "GET", &format!("/stream?link={hash}"), &[]).await;
        assert_eq!(redirect.status, 302);
        let body = format!(r#"{{"link":"{hash}","prebuffer_seconds":0}}"#);
        let play = request_with_body(
            addr,
            "POST",
            "/api/v1/play",
            &[("Content-Type", "application/json")],
            body.as_bytes(),
        )
        .await;
        assert_eq!(play.status, 200, "{}", String::from_utf8_lossy(&play.body));
        let play: serde_json::Value = serde_json::from_slice(&play.body).unwrap();
        (
            redirect.header("location").unwrap().to_owned(),
            play["file_index"].as_u64().unwrap(),
        )
    };
    // The first episode, not the largest file.
    assert_eq!(starts().await, (format!("/stream/{hash}/0/S01E01.mkv"), 0));
    // After the last one watched.
    let watched = format!("/api/v1/torrents/{hash}/files/0/watched");
    assert_eq!(request(addr, "PUT", &watched, &[]).await.status, 204);
    assert_eq!(starts().await, (format!("/stream/{hash}/1/S01E02.mkv"), 1));
    // An explicit file still wins.
    let chosen = request(addr, "GET", &format!("/stream?link={hash}&file=2"), &[]).await;
    assert!(
        chosen
            .header("location")
            .unwrap()
            .starts_with(&format!("/stream/{hash}/2/"))
    );
    engine.shutdown().await;
}

/// The status line and headers of one raw request (it sets its own Host).
async fn raw_head(addr: SocketAddr, request: &str) -> String {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(request.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut buf)).await;
    let text = String::from_utf8_lossy(&buf).into_owned();
    text.split("\r\n\r\n")
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// Stream and playlist responses are never sniffed or run as a page, and
/// without a token they answer only Host names a rebinding page cannot use.
#[tokio::test]
async fn tokenless_playback_is_sandboxed_and_checks_the_host() {
    let fx = Fixture::new(64 * 1024, &[256 * 1024], 95);
    let engine = Engine::start(EngineConfig {
        dht: false,
        upnp: false,
        listen: None,
        ..EngineConfig::default()
    })
    .await;
    let torrent = engine.add(fx.meta(), AddOptions::default()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = seedpipe_httpd::with_playback_hosts(
        seedpipe_httpd::router(engine.clone()),
        seedpipe_httpd::PlaybackHosts::new(["Media.Example.org".to_owned()]),
    );
    tokio::spawn(seedpipe_httpd::serve_router(
        app,
        listener,
        std::future::pending(),
    ));
    let hash = torrent.info_hash().as_string();
    let get = |path: String, host: &str| {
        format!(
            "GET {path} HTTP/1.1\r\nHost: {host}\r\nRange: bytes=0-0\r\nConnection: close\r\n\r\n"
        )
    };
    let playlist = format!("/playlist/{hash}.m3u");
    for host in [
        addr.to_string(),
        "tvbox.local:7373".into(),
        "media.example.org".into(),
    ] {
        let head = raw_head(addr, &get(playlist.clone(), &host)).await;
        assert!(head.starts_with("http/1.1 200"), "{host}: {head}");
        assert!(head.contains("x-content-type-options: nosniff"), "{head}");
        assert!(head.contains("content-security-policy: sandbox"), "{head}");
    }
    let head = raw_head(addr, &get(playlist.clone(), "evil.example:7373")).await;
    assert!(head.starts_with("http/1.1 403"), "{head}");
    assert!(head.contains("x-content-type-options: nosniff"), "{head}");
    let head = raw_head(addr, &get(format!("/stream/{hash}/0"), "evil.example")).await;
    assert!(head.starts_with("http/1.1 403"), "{head}");
    // Media itself (HEAD: nothing to download from the swarm here).
    let request =
        format!("HEAD /stream/{hash}/0 HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    let head = raw_head(addr, &request).await;
    assert!(head.starts_with("http/1.1 200"), "{head}");
    assert!(head.contains("x-content-type-options: nosniff"), "{head}");
    assert!(head.contains("content-security-policy: sandbox"), "{head}");
    // A token makes the Host name irrelevant: links are signed.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let signed = listener.local_addr().unwrap();
    let app = seedpipe_httpd::router_with(
        engine.clone(),
        std::sync::Arc::new(seedpipe_httpd::TokenAuth::new("k")),
    );
    tokio::spawn(seedpipe_httpd::serve_router(
        app,
        listener,
        std::future::pending(),
    ));
    let head = raw_head(signed, &get(playlist, "evil.example")).await;
    assert!(head.starts_with("http/1.1 401"), "{head}");
    engine.shutdown().await;
}

/// A magnet whose metadata never comes answers `metadata-timeout`, one with
/// nowhere to find peers `metadata-unavailable`, and a mistyped detail its own
/// problem rather than "invalid torrent".
#[tokio::test]
async fn magnet_adds_tell_timeouts_from_other_failures() {
    // A tracker that accepts and never answers: no peer ever arrives.
    let tracker = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tracker_addr = tracker.local_addr().unwrap();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = tracker.accept().await {
            held.push(socket);
        }
    });
    let engine = Engine::start(EngineConfig {
        dht: false,
        upnp: false,
        // A peer port, so the tracker is asked at all.
        listen: Some("127.0.0.1:0".parse().unwrap()),
        metadata_timeout: Duration::from_millis(300),
        ..EngineConfig::default()
    })
    .await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(seedpipe_httpd::serve(
        engine.clone(),
        listener,
        std::future::pending(),
    ));
    let add = |body: String| async move {
        let r = request_with_body(
            addr,
            "POST",
            "/api/v1/torrents",
            &[("Content-Type", "application/json")],
            body.as_bytes(),
        )
        .await;
        let problem: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
        (
            r.status,
            problem["type"].as_str().unwrap_or_default().to_owned(),
        )
    };
    let tracked = format!(
        r#"{{"link": "magnet:?xt=urn:btih:{}&tr=http%3A%2F%2F{tracker_addr}%2Fannounce"}}"#,
        "ab".repeat(20)
    );
    assert_eq!(
        add(tracked).await,
        (504, "urn:seedpipe:problem:metadata-timeout".into())
    );
    let nowhere = format!(r#"{{"link": "{}"}}"#, "cd".repeat(20));
    assert_eq!(
        add(nowhere).await,
        (502, "urn:seedpipe:problem:metadata-unavailable".into())
    );
    let typo = format!(r#"{{"link": "{}", "category": "movi"}}"#, "cd".repeat(20));
    assert_eq!(
        add(typo).await,
        (400, "urn:seedpipe:problem:invalid-category".into())
    );
    let detail = format!(r#"{{"link": "{}", "title": 5}}"#, "cd".repeat(20));
    assert_eq!(
        add(detail).await,
        (400, "urn:seedpipe:problem:invalid-torrent-details".into())
    );
    let bad = r#"{"link": "not a magnet"}"#.to_owned();
    assert_eq!(
        add(bad).await,
        (400, "urn:seedpipe:problem:invalid-torrent".into())
    );
    assert!(engine.list().is_empty());
    engine.shutdown().await;
}

/// An HTTP tracker that names `peers`; with none it accepts and never answers.
async fn tracker(peers: Vec<SocketAddr>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((mut socket, _)) = listener.accept().await {
            if peers.is_empty() {
                held.push(socket);
                continue;
            }
            let mut body = format!("d8:intervali1800e5:peers{}:", peers.len() * 6).into_bytes();
            for peer in &peers {
                let SocketAddr::V4(v4) = peer else { continue };
                body.extend_from_slice(&v4.ip().octets());
                body.extend_from_slice(&v4.port().to_be_bytes());
            }
            body.push(b'e');
            tokio::spawn(async move {
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let Ok(byte) = socket.read_u8().await else {
                        return;
                    };
                    request.push(byte);
                }
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            });
        }
    });
    addr
}

/// A server whose engine finds peers only through trackers and gives up on
/// metadata after `metadata_timeout`.
async fn tracked_server(metadata_timeout: Duration) -> (Engine, SocketAddr) {
    let engine = Engine::start(EngineConfig {
        dht: false,
        upnp: false,
        // A peer port, so trackers are asked at all.
        listen: Some("127.0.0.1:0".parse().unwrap()),
        metadata_timeout,
        ..EngineConfig::default()
    })
    .await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(seedpipe_httpd::serve(
        engine.clone(),
        listener,
        std::future::pending(),
    ));
    (engine, addr)
}

fn tracked_magnet(byte: u8, tracker: SocketAddr) -> String {
    format!(
        "magnet:?xt=urn:btih:{}&tr=http%3A%2F%2F{tracker}%2Fannounce",
        format!("{byte:02x}").repeat(20)
    )
}

/// POST `body` as JSON; the status, the problem type (if any) and how long it took.
async fn post_json(addr: SocketAddr, path: &str, body: String) -> (u16, String, Duration) {
    let started = std::time::Instant::now();
    let r = request_with_body(
        addr,
        "POST",
        path,
        &[("Content-Type", "application/json")],
        body.as_bytes(),
    )
    .await;
    let problem: serde_json::Value = serde_json::from_slice(&r.body).unwrap_or_default();
    let kind = problem["type"].as_str().unwrap_or_default();
    let kind = kind.strip_prefix("urn:seedpipe:problem:").unwrap_or(kind);
    (r.status, kind.to_owned(), started.elapsed())
}

/// `wait_seconds` sets how long a play or an add waits for a magnet's metadata
/// (0 to 120); unasked, a play outwaits the engine's lookup and an add waits 20 s.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn metadata_waits_follow_wait_seconds() {
    // The engine gives up after 22 s: past an add's 20 s, inside a play's 27 s.
    let (engine, addr) = tracked_server(Duration::from_secs(22)).await;
    let silent = tracker(Vec::new()).await;
    let link = |byte| tracked_magnet(byte, silent);
    let refused = [
        (
            "/api/v1/play",
            format!(r#"{{"link":"{}","wait_seconds":121}}"#, link(1)),
        ),
        (
            "/api/v1/play",
            format!(r#"{{"link":"{}","wait_seconds":-1}}"#, link(1)),
        ),
        (
            "/api/v1/torrents?wait_seconds=121",
            format!(r#"{{"link":"{}"}}"#, link(1)),
        ),
        (
            "/api/v1/torrents?wait_seconds=soon",
            format!(r#"{{"link":"{}"}}"#, link(1)),
        ),
        (
            "/api/v1/torrents",
            format!(r#"{{"link":"{}","wait_seconds":"5"}}"#, link(1)),
        ),
        (
            "/api/v1/torrents?wait_seconds=5",
            format!(r#"{{"link":"{}","wait_seconds":5}}"#, link(1)),
        ),
    ];
    for (path, body) in refused {
        let (status, kind, _) = post_json(addr, path, body.clone()).await;
        assert_eq!(status, 400, "{path} {body}");
        let want = if path.contains("play") {
            "invalid-play-request"
        } else {
            "invalid-wait"
        };
        assert_eq!(kind, want, "{path} {body}");
    }
    assert!(engine.list().is_empty() && !engine.is_resolving(&"01".repeat(20).parse().unwrap()));
    // A null wait_seconds is the default on both endpoints.
    let (play_default, add_default, play_short, add_query, add_body, add_now) = tokio::join!(
        post_json(
            addr,
            "/api/v1/play",
            format!(r#"{{"link":"{}","wait_seconds":null}}"#, link(2))
        ),
        post_json(
            addr,
            "/api/v1/torrents",
            format!(r#"{{"link":"{}","wait_seconds":null}}"#, link(3))
        ),
        post_json(
            addr,
            "/api/v1/play",
            format!(r#"{{"link":"{}","wait_seconds":1}}"#, link(4))
        ),
        post_json(
            addr,
            "/api/v1/torrents?wait_seconds=1",
            format!(r#"{{"link":"{}"}}"#, link(5))
        ),
        post_json(
            addr,
            "/api/v1/torrents",
            format!(r#"{{"link":"{}","wait_seconds":1}}"#, link(6))
        ),
        post_json(
            addr,
            "/api/v1/torrents?wait_seconds=0",
            format!(r#"{{"link":"{}"}}"#, link(7))
        ),
    );
    // A play outwaits the engine's lookup and reports how it ended.
    assert_eq!(
        (play_default.0, play_default.1.as_str()),
        (504, "metadata-timeout")
    );
    assert!(
        play_default.2 >= Duration::from_secs(21),
        "{:?}",
        play_default.2
    );
    assert_eq!(
        (add_default.0, add_default.1.as_str()),
        (503, "torrent-unavailable")
    );
    assert!(
        (Duration::from_secs(19)..Duration::from_secs(22)).contains(&add_default.2),
        "{:?}",
        add_default.2
    );
    for (short, limit) in [(play_short, 5), (add_query, 5), (add_body, 5), (add_now, 3)] {
        assert_eq!((short.0, short.1.as_str()), (503, "torrent-unavailable"));
        assert!(short.2 < Duration::from_secs(limit), "{:?}", short.2);
    }
    engine.shutdown().await;
}

/// A long wait ends as soon as the metadata arrives.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_metadata_wait_ends_when_the_metadata_arrives() {
    let fx = Fixture::new(64 * 1024, &[1024 * 1024], 93);
    let peer = seeder(&fx, Faults::default()).await;
    let (engine, addr) = tracked_server(Duration::from_secs(60)).await;
    let tracker = tracker(vec![peer]).await;
    let magnet = format!(
        "magnet:?xt=urn:btih:{}&tr=http%3A%2F%2F{tracker}%2Fannounce",
        fx.info_hash.as_string()
    );
    let body = format!(r#"{{"link":"{magnet}","wait_seconds":120,"prebuffer_seconds":0}}"#);
    let (status, kind, took) = post_json(addr, "/api/v1/play", body).await;
    assert_eq!(status, 201, "{kind}");
    assert!(took < Duration::from_secs(15), "{took:?}");
    engine.shutdown().await;
}

/// `temporary=true` lets a player that can only open a URL play a torrent
/// that is not registered; without it nothing is ever added.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_stream_shortcut_adds_a_temporary_torrent_when_asked() {
    let fx = Fixture::new(64 * 1024, &[1024 * 1024], 94);
    let peer = seeder(&fx, Faults::default()).await;
    let (engine, addr) = tracked_server(Duration::from_secs(60)).await;
    let tracker = tracker(vec![peer]).await;
    let hash = fx.info_hash.as_string();
    let shortcut = format!(
        "/stream?link=magnet%3A%3Fxt%3Durn%3Abtih%3A{hash}%26tr%3Dhttp%253A%252F%252F{tracker}%252Fannounce"
    );
    let asked = format!("{shortcut}&temporary=true");
    let page = [("Sec-Fetch-Site", "cross-site")];
    for (path, headers, status) in [
        (&shortcut, &[][..], 404),
        (&format!("{shortcut}&temporary=false"), &[], 404),
        (&format!("{shortcut}&temporary=1"), &[], 400),
        (&asked, &page, 403),
    ] {
        let answer = request(addr, "GET", path, headers).await;
        assert_eq!(answer.status, status, "{path}");
    }
    assert!(engine.list().is_empty() && !engine.is_resolving(&fx.info_hash));

    let redirect = request(addr, "GET", &asked, &[]).await;
    assert_eq!(redirect.status, 302);
    let stream = redirect.header("location").unwrap();
    assert!(stream.starts_with(&format!("/stream/{hash}/0")), "{stream}");
    assert!(engine.get(&fx.info_hash).unwrap().is_temporary());
    let played = request(addr, "GET", stream, &[]).await;
    assert_eq!(played.status, 200);
    assert!(!played.truncated && played.body == *fx.data, "bytes differ");
    // Registered now: the plain shortcut finds it and leaves it temporary.
    assert_eq!(request(addr, "GET", &shortcut, &[]).await.status, 302);
    assert!(engine.get(&fx.info_hash).unwrap().is_temporary());

    // A kept torrent stays kept.
    let body = format!(r#"{{"link":"{hash}"}}"#);
    assert_eq!(post_json(addr, "/api/v1/torrents", body).await.0, 200);
    assert_eq!(request(addr, "GET", &asked, &[]).await.status, 302);
    assert!(!engine.get(&fx.info_hash).unwrap().is_temporary());
    engine.shutdown().await;
}

#[tokio::test]
async fn torrent_registration_reports_creation_once_and_structured_errors() {
    let fx = Fixture::new(64 * 1024, &[1024 * 1024], 92);
    let engine = Engine::start(EngineConfig {
        dht: false,
        listen: None,
        ..EngineConfig::default()
    })
    .await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(seedpipe_httpd::serve(
        engine.clone(),
        listener,
        std::future::pending(),
    ));
    let api = "/api/v1/torrents";
    let payload = [b"d4:info", fx.meta_info.as_slice(), b"e"].concat();
    let headers = [("Content-Type", "application/x-bittorrent")];
    let (a, b) = tokio::join!(
        request_with_body(addr, "POST", api, &headers, &payload),
        request_with_body(addr, "POST", api, &headers, &payload)
    );
    let (created, reused) = if a.status == 201 { (a, b) } else { (b, a) };
    assert_eq!(created.status, 201);
    assert_eq!(reused.status, 200);
    assert_eq!(
        created.header("location"),
        Some(format!("{api}/{}", fx.info_hash.as_string()).as_str())
    );
    assert_eq!(engine.list().len(), 1);
    let invalid = request_with_body(
        addr,
        "POST",
        api,
        &[("Content-Type", "text/plain")],
        b"test",
    )
    .await;
    assert_eq!(invalid.status, 415);
    assert_eq!(
        invalid.header("content-type"),
        Some("application/problem+json")
    );
    let problem: serde_json::Value = serde_json::from_slice(&invalid.body).unwrap();
    assert_eq!(
        problem["type"],
        "urn:seedpipe:problem:unsupported-media-type"
    );
    assert_eq!(problem["status"], 415);
    // A .torrent over axum's 2 MB default (a big pack's piece hashes) is read
    // and judged, not refused for its size.
    let big = vec![b'x'; 3 << 20];
    let large = request_with_body(addr, "POST", api, &headers, &big).await;
    let problem: serde_json::Value = serde_json::from_slice(&large.body).unwrap();
    assert_ne!(problem["type"], "urn:seedpipe:problem:invalid-body");
    assert_eq!(large.status, 400);
    // Piece length 0 used to panic inside the metainfo parser (CDX-1).
    let zero = b"d4:infod6:lengthi10e4:name1:x12:piece lengthi0e6:pieces20:aaaaaaaaaaaaaaaaaaaaee";
    let zero = request_with_body(addr, "POST", api, &headers, zero).await;
    assert_eq!(zero.status, 400);
    let problem: serde_json::Value = serde_json::from_slice(&zero.body).unwrap();
    assert_eq!(problem["type"], "urn:seedpipe:problem:invalid-torrent");
    engine.shutdown().await;
}

#[tokio::test]
async fn status_distinguishes_a_connected_swarm_from_ready_stream_bytes() {
    let fx = Fixture::new(256 * 1024, &[1024 * 1024], 92);
    let (peer, requested) = stalling_seeder(&fx).await;
    let engine = Engine::start(EngineConfig {
        dht: false,
        listen: None,
        ..EngineConfig::default()
    })
    .await;
    let torrent = engine
        .add(
            fx.meta(),
            AddOptions {
                peers: vec![peer],
                ..AddOptions::default()
            },
        )
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = seedpipe_httpd::router_with(
        engine.clone(),
        std::sync::Arc::new(seedpipe_httpd::TokenAuth::new("status-secret")),
    );
    tokio::spawn(seedpipe_httpd::serve_router(
        router,
        listener,
        std::future::pending(),
    ));
    let auth = [("Authorization", "Bearer status-secret")];
    let status_path = format!(
        "/api/v1/torrents/{}/status",
        torrent.info_hash().as_string()
    );
    let denied = request(addr, "GET", "/api/v1/status", &[]).await;
    assert_eq!(denied.status, 401);
    let daemon = request(addr, "GET", "/api/v1/status", &auth).await;
    assert_eq!(daemon.status, 200);
    let daemon: serde_json::Value = serde_json::from_slice(&daemon.body).unwrap();
    assert_eq!(daemon["cache"]["budget_bytes"], 64 << 20);
    let stream = tokio::spawn({
        let path = path(&torrent, 0);
        async move { request(addr, "GET", &path, &auth).await }
    });
    tokio::time::timeout(Duration::from_secs(3), async {
        while !requested.load(Ordering::Acquire) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            let response = request(addr, "GET", "/api/v1/torrents", &auth).await;
            let list: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
            assert_eq!(list[0]["size_bytes"], fx.data.len());
            if list[0]["connected_seeders"] == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let status = request(addr, "GET", &status_path, &auth).await;
    assert_eq!(status.status, 200);
    let status: serde_json::Value = serde_json::from_slice(&status.body).unwrap();
    assert_eq!(status["peers"]["connected"], 1);
    assert_eq!(status["peers"]["unchoked"], 1);
    // Turnover and head-rescue counters (none in a one-seeder swarm).
    assert_eq!(status["peers"]["dropped_slow"], 0);
    assert_eq!(status["requests"]["rescue_retracts"], 0);
    assert!(status["requests"]["rescue_dups"].is_u64());
    assert_eq!(status["streams"][0]["buffer_ready_bytes"], 0);
    assert!(status["streams"][0]["waiting_ms"].is_u64());
    assert!(
        status["streams"][0]["target_window_bytes"]
            .as_u64()
            .unwrap()
            > 0
    );
    stream.abort();
    engine.shutdown().await;
}

#[tokio::test]
async fn status_reports_verified_buffer_within_the_file_range() {
    let fx = Fixture::new(64 * 1024, &[1000, 256 * 1024], 93);
    let (engine, torrent, addr) = setup(&fx).await;
    let warmed = request(addr, "GET", &path(&torrent, 1), &[]).await;
    assert_eq!(warmed.body, fx.data[1000..]);

    let start = 62 * 1024 + 5;
    let end = 70 * 1024 + 7;
    let reader = torrent
        .open_range(seedpipe_types::FileIdx(1), start, end)
        .unwrap();
    let route = format!(
        "/api/v1/torrents/{}/status",
        torrent.info_hash().as_string()
    );
    let status = request(addr, "GET", &route, &[]).await;
    assert_eq!(status.status, 200);
    assert_eq!(status.header("cache-control"), Some("no-store"));
    let status: serde_json::Value = serde_json::from_slice(&status.body).unwrap();
    let stream = status["streams"]
        .as_array()
        .unwrap()
        .iter()
        .find(|stream| stream["range_start_bytes"] == start)
        .unwrap();
    assert_eq!(stream["read_offset_bytes"], start);
    assert_eq!(stream["buffer_ready_bytes"], end - start);
    assert_eq!(stream["buffer_scan_limited"], false);
    drop(reader);
    tokio::time::timeout(Duration::from_secs(5), async {
        while !torrent.counters().asleep.load(Ordering::Acquire) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let asleep = request(addr, "GET", &route, &[]).await;
    let asleep: serde_json::Value = serde_json::from_slice(&asleep.body).unwrap();
    assert_eq!(asleep["state"], "asleep");
    assert_eq!(asleep["cache"]["reserved_bytes"], 0);
    assert!(asleep["streams"].as_array().unwrap().is_empty());
    assert!(torrent.counters().asleep.load(Ordering::Acquire));
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_head_sends_zero_requests() {
    let fx = Fixture::new(256 * 1024, &[3 * 1024 * 1024 + 5], 11);
    let (eng, t, addr) = setup(&fx).await;
    let r = request(addr, "HEAD", &path(&t, 0), &[]).await;
    assert_eq!(r.status, 200);
    assert_eq!(
        r.header("content-length"),
        Some(&*(fx.data.len()).to_string())
    );
    assert_eq!(r.header("accept-ranges"), Some("bytes"));
    assert!(r.header("etag").is_some());
    let r = request(addr, "HEAD", &path(&t, 0), &[("Range", "bytes=10-19")]).await;
    assert_eq!(r.status, 206);
    assert_eq!(r.header("content-length"), Some("10"));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let c = t.counters();
    assert_eq!(
        c.bytes_received.load(Ordering::Relaxed),
        0,
        "HEAD downloaded nothing"
    );
    assert_eq!(
        c.readers.load(Ordering::Relaxed),
        0,
        "HEAD opened no reader"
    );
    eng.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_ranges_and_status_codes() {
    let fx = Fixture::new(64 * 1024, &[1_000_000, 700_000], 12);
    let (eng, t, addr) = setup(&fx).await;
    let base = fx.file_offset(1) as usize;
    let full = request(addr, "GET", &path(&t, 1), &[]).await;
    assert_eq!(full.status, 200);
    assert!(full.body == fx.data[base..base + 700_000], "full body");
    // By the torrent's file name (f1.bin), not the decorative name in the URL.
    assert_eq!(
        full.header("content-type"),
        Some("application/octet-stream")
    );
    let r = request(addr, "GET", &path(&t, 1), &[("Range", "bytes=1000-1999")]).await;
    assert_eq!(r.status, 206);
    assert_eq!(r.header("content-range"), Some("bytes 1000-1999/700000"));
    assert!(r.body == fx.data[base + 1000..base + 2000]);
    let r = request(addr, "GET", &path(&t, 1), &[("Range", "bytes=-100")]).await;
    assert_eq!(r.status, 206);
    assert!(r.body == fx.data[base + 699_900..base + 700_000]);
    let r = request(addr, "GET", &path(&t, 1), &[("Range", "bytes=700000-")]).await;
    assert_eq!(r.status, 416);
    assert_eq!(r.header("content-range"), Some("bytes */700000"));
    let etag = full.header("etag").unwrap().to_string();
    let r = request(
        addr,
        "GET",
        &path(&t, 1),
        &[("Range", "bytes=0-9"), ("If-Range", &etag)],
    )
    .await;
    assert_eq!(r.status, 206, "matching If-Range keeps the range");
    let r = request(
        addr,
        "GET",
        &path(&t, 1),
        &[("Range", "bytes=0-9"), ("If-Range", "\"x\"")],
    )
    .await;
    assert_eq!(r.status, 200, "stale If-Range sends the full body");
    assert_eq!(r.body.len(), 700_000);
    let bad = format!("/stream/{}/9", t.info_hash().as_string());
    assert_eq!(request(addr, "GET", &bad, &[]).await.status, 404);
    assert_eq!(request(addr, "GET", "/stream/zz/0", &[]).await.status, 404);
    assert_eq!(request(addr, "GET", "/healthz", &[]).await.status, 200);
    // Five bodies went out: each reader counts its bytes and one first byte.
    let totals = eng.metrics();
    assert_eq!(
        totals.stream_served_bytes.load(Ordering::Relaxed),
        700_000 + 1000 + 100 + 10 + 700_000
    );
    assert_eq!(totals.stream_opens.get(0), 5);
    assert_eq!(totals.stream_first_byte.snapshot().count, 5);
    eng.shutdown().await;
    // Stopping the actors flushes their scheduler counts into the totals.
    let sched = &totals.sched;
    let accepted = sched.blocks_received.get(0);
    assert!(accepted > 0);
    assert!(sched.requests.load(Ordering::Relaxed) >= accepted);
    assert_eq!(sched.piece_resets.get(0), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_error_after_headers_resets() {
    // No seeders: the body can never complete. Removing the torrent ends the stream
    // with an error, which must cut the connection short, never end it cleanly.
    let fx = Fixture::new(64 * 1024, &[2 * 1024 * 1024], 13);
    let eng = Engine::start(EngineConfig::default()).await;
    let t = eng.add(fx.meta(), AddOptions::default()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let e = eng.clone();
    tokio::spawn(async move {
        let _ = seedpipe_httpd::serve(e, listener, std::future::pending()).await;
    });
    let p = path(&t, 0);
    let ih = t.info_hash();
    let client = tokio::spawn(async move { request(addr, "GET", &p, &[]).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    eng.remove(&ih).await.unwrap();
    let r = client.await.unwrap();
    assert_eq!(r.status, 200);
    assert!(r.truncated, "the body must end short, not cleanly");
    eng.shutdown().await;
}

#[tokio::test]
async fn stalled_http_body_reaches_watchdog_and_ends_short() {
    let fx = Fixture::new(256 * 1024, &[1024 * 1024], 92);
    let (peer, requested) = stalling_seeder(&fx).await;
    let mut cfg = EngineConfig {
        dht: false,
        listen: None,
        ..EngineConfig::default()
    };
    cfg.sched.stall_ladder = [20, 40, 80, 160].map(seedpipe_types::ticks::ms);
    let engine = Engine::start(cfg).await;
    let torrent = engine
        .add(
            fx.meta(),
            AddOptions {
                peers: vec![peer],
                ..AddOptions::default()
            },
        )
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let e = engine.clone();
    tokio::spawn(async move {
        seedpipe_httpd::serve(e, listener, std::future::pending())
            .await
            .unwrap();
    });
    let response = tokio::time::timeout(
        Duration::from_secs(3),
        request(addr, "GET", &path(&torrent, 0), &[]),
    )
    .await
    .unwrap();
    assert_eq!(response.status, 200);
    assert!(requested.load(Ordering::Acquire));
    assert!(response.truncated);
    assert_eq!(torrent.counters().stalls.load(Ordering::Relaxed), 1);
    engine.remove(&torrent.info_hash()).await.unwrap();
    let metrics = request(addr, "GET", "/metrics", &[]).await;
    let metrics = std::str::from_utf8(&metrics.body).unwrap();
    assert!(metrics.contains("\nseedpipe_streams_stalled 0\n"));
    assert!(metrics.contains("\nseedpipe_stall_warnings_total 1\n"));
    // Engine-wide totals outlive the removed torrent; the old per-torrent sum is gone.
    assert!(metrics.contains("\nseedpipe_torrents 0\n"));
    assert!(!metrics.contains("seedpipe_active_torrent_stalls"));
    assert!(!metrics.contains("seedpipe_payload_bytes"));
    assert!(metrics.contains("\n# TYPE seedpipe_cache_charged_bytes gauge\n"));
    // The watchdog climbed every step once, then gave the stream up.
    assert!(
        metrics.contains("\nseedpipe_stream_failures_total 1\n"),
        "{metrics}"
    );
    // The seeder holds the piece but never sends it.
    assert!(
        metrics.contains("\nseedpipe_stream_stall_failures_total{cause=\"no_progress\"} 1\n"),
        "{metrics}"
    );
    for level in 1..=3 {
        let line = format!("\nseedpipe_stream_watchdog_escalations_total{{level=\"{level}\"}} 1\n");
        assert!(metrics.contains(&line), "{metrics}");
    }
    assert!(metrics.contains("\nseedpipe_stream_opens_total{kind=\"player\"} 1\n"));
    assert!(metrics.contains("\nseedpipe_stream_opens_total{kind=\"prebuffer\"} 0\n"));
    assert!(
        metrics.contains("\nseedpipe_peer_dials_total{result=\"ok\"} 1\n"),
        "{metrics}"
    );
    // The removed torrent's scheduler counts were flushed when its actor stopped.
    let requests = metrics
        .lines()
        .find_map(|l| l.strip_prefix("seedpipe_sched_requests_total "))
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or_default();
    assert!(requests > 0, "{metrics}");
    assert!(metrics.contains("\nseedpipe_sched_blocks_received_total{result=\"accepted\"} 0\n"));
    assert!(metrics.contains("\nseedpipe_requests_on_wire 0\n"));
    engine.shutdown().await;
}

/// Cache-hit TTFB (DESIGN §12: p99 <= 2 ms). Run in release:
/// `cargo test -p seedpipe-httpd --release -- --ignored --nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "latency gate; run in release"]
async fn it_cache_hit_ttfb() {
    let fx = Fixture::new(256 * 1024, &[8 * 1024 * 1024], 14);
    let (eng, t, addr) = setup(&fx).await;
    // Warm: the whole file is verified and in the 32 MiB cache.
    let warm = request(addr, "GET", &path(&t, 0), &[]).await;
    assert_eq!(warm.body.len(), fx.data.len());
    let mut samples = Vec::new();
    let mut x = 77u64;
    for _ in 0..300 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let start = x % (fx.data.len() as u64 - 4096);
        let range = format!("bytes={start}-{}", start + 4095);
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.set_nodelay(true).unwrap();
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: x\r\nRange: {range}\r\nConnection: close\r\n\r\n",
            path(&t, 0)
        );
        let began = std::time::Instant::now();
        s.write_all(req.as_bytes()).await.unwrap();
        let mut buf = vec![0u8; 8192];
        let mut got = Vec::new();
        // First body byte: after the blank line ending the headers.
        loop {
            let n = s.read(&mut buf).await.unwrap();
            assert!(n > 0);
            got.extend_from_slice(&buf[..n]);
            if let Some(i) = got.windows(4).position(|w| w == b"\r\n\r\n")
                && got.len() > i + 4
            {
                break;
            }
        }
        samples.push(began.elapsed());
    }
    samples.sort();
    let p50 = samples[samples.len() / 2];
    let p99 = samples[samples.len() * 99 / 100];
    println!(
        "cache-hit TTFB: p50 {p50:?} p99 {p99:?} max {:?}",
        samples.last().unwrap()
    );
    support::bench_record("cache_hit_ttfb.p50_ns", p50.as_nanos() as u64);
    support::bench_record("cache_hit_ttfb.p99_ns", p99.as_nanos() as u64);
    assert!(p99 <= Duration::from_millis(2), "p99 {p99:?} > 2 ms");
    eng.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_token_auth() {
    let fx = Fixture::new(64 * 1024, &[100_000], 15);
    let peers = vec![seeder(&fx, Faults::default()).await];
    let eng = Engine::start(EngineConfig::default()).await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers,
                ..AddOptions::default()
            },
        )
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = seedpipe_httpd::router_with(
        eng.clone(),
        std::sync::Arc::new(seedpipe_httpd::TokenAuth::new("k e/y")),
    );
    tokio::spawn(async move {
        let _ = seedpipe_httpd::serve_router(app, listener, std::future::pending()).await;
    });
    let p = path(&t, 0);
    let r = request(addr, "GET", &p, &[]).await;
    assert_eq!(r.status, 401);
    assert!(r.header("www-authenticate").is_some());
    assert_eq!(
        request(addr, "HEAD", &p, &[("X-Seedpipe-Token", "nope")])
            .await
            .status,
        401
    );
    let forbidden = request(addr, "GET", "/api/v1/status?token=k%20e%2Fy", &[]).await;
    assert_eq!(forbidden.status, 401);
    assert_eq!(
        request(addr, "HEAD", &format!("{p}?token=k%20e%2Fy"), &[])
            .await
            .status,
        401
    );
    let mint = format!("/api/v1/torrents/{}/playback", t.info_hash().as_string());
    let signed = request_with_body(
        addr,
        "POST",
        &mint,
        &[
            ("Authorization", "Bearer k e/y"),
            ("Content-Type", "application/json"),
        ],
        br#"{"file":0}"#,
    )
    .await;
    assert_eq!(signed.status, 200);
    assert_eq!(signed.header("cache-control"), Some("no-store"));
    let signed: serde_json::Value = serde_json::from_slice(&signed.body).unwrap();
    assert_eq!(signed["expires_in_seconds"], 14400);
    let signed_url = signed["path"].as_str().unwrap();
    let (_, credential) = signed_url.split_once('?').unwrap();
    for path in [
        format!("/metrics?{credential}"),
        format!("/api/v1/status?{credential}"),
        format!("/stream/{}/1?{credential}", t.info_hash().as_string()),
        format!("/playlist/{}.m3u?{credential}", t.info_hash().as_string()),
    ] {
        assert_eq!(request(addr, "GET", &path, &[]).await.status, 401, "{path}");
    }
    let ok = request(addr, "GET", signed_url, &[]).await;
    assert_eq!(ok.status, 200);
    assert!(ok.body == *fx.data);
    let ok = request(addr, "HEAD", &p, &[("Authorization", "Bearer k e/y")]).await;
    assert_eq!(ok.status, 200);
    assert_eq!(
        request(addr, "GET", "/healthz", &[]).await.status,
        200,
        "health stays open"
    );
    eng.shutdown().await;
}

/// A series: the playlist lists the episodes in natural order (E2 before E10),
/// skips non-media files, carries the token, and every entry streams.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_series_playlist() {
    let named: Vec<(String, u64)> = [
        ("Show.S01E10.mkv", 70_000u64),
        ("Show.S01E2.mkv", 60_000),
        ("Show.S01E1.mkv", 50_000),
        ("readme.txt", 300),
        ("Show.S01E3.mp4", 40_000),
    ]
    .iter()
    .map(|(n, l)| (n.to_string(), *l))
    .collect();
    let fx = Fixture::named(16 * 1024, &named, 16);
    let peers = vec![seeder(&fx, Faults::default()).await];
    let eng = Engine::start(EngineConfig::default()).await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers,
                ..AddOptions::default()
            },
        )
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = seedpipe_httpd::router_with(
        eng.clone(),
        std::sync::Arc::new(seedpipe_httpd::TokenAuth::new("k")),
    );
    tokio::spawn(async move {
        let _ = seedpipe_httpd::serve_router(app, listener, std::future::pending()).await;
    });
    let ih = t.info_hash().as_string();
    let unauth = request(addr, "GET", &format!("/playlist/{ih}.m3u"), &[]).await;
    assert_eq!(unauth.status, 401, "the playlist is behind auth too");
    let link = request_with_body(
        addr,
        "POST",
        &format!("/api/v1/torrents/{ih}/playback"),
        &[
            ("Authorization", "Bearer k"),
            ("Content-Type", "application/json"),
        ],
        b"{}",
    )
    .await;
    assert_eq!(link.status, 200);
    let link: serde_json::Value = serde_json::from_slice(&link.body).unwrap();
    let playlist = link["path"].as_str().unwrap();
    let (_, credential) = playlist.split_once('?').unwrap();
    let r = request(addr, "GET", playlist, &[]).await;
    assert_eq!(r.status, 200);
    let body = String::from_utf8(r.body).unwrap();
    let titles: Vec<&str> = body
        .lines()
        .filter_map(|l| l.strip_prefix("#EXTINF:-1,"))
        .collect();
    assert_eq!(
        titles,
        [
            "Show.S01E1.mkv",
            "Show.S01E2.mkv",
            "Show.S01E3.mp4",
            "Show.S01E10.mkv"
        ]
    );
    // Absolute on the requested host: many players do not resolve relative entries.
    let origin = format!("http://{addr}/stream/");
    let urls: Vec<&str> = body
        .lines()
        .filter_map(|l| l.strip_prefix(origin.as_str()))
        .collect();
    assert_eq!(urls.len(), 4, "{body}");
    let lens = [50_000u64, 60_000, 40_000, 70_000];
    for (rest, len) in urls.iter().zip(lens) {
        let path = &format!("/stream/{rest}");
        assert!(path.ends_with(credential), "{path}");
        let got = request(addr, "GET", path, &[]).await;
        assert_eq!(got.status, 200, "{path}");
        assert_eq!(got.body.len() as u64, len, "{path}");
    }
    eng.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn prebuffer_endpoints_warm_a_file_and_report_health() {
    let fx = Fixture::new(64 * 1024, &[3 << 20, 4096], 94);
    let peers = vec![
        seeder(&fx, Faults::default()).await,
        seeder(&fx, Faults::default()).await,
    ];
    let engine = Engine::start(EngineConfig {
        cache_bytes: 32 << 20,
        hash_threads: Some(2),
        dht: false,
        listen: None,
        ..EngineConfig::default()
    })
    .await;
    let torrent = engine
        .add(
            fx.meta(),
            AddOptions {
                peers,
                ..AddOptions::default()
            },
        )
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = seedpipe_httpd::router_with(
        engine.clone(),
        std::sync::Arc::new(seedpipe_httpd::TokenAuth::new("warm")),
    );
    tokio::spawn(seedpipe_httpd::serve_router(
        router,
        listener,
        std::future::pending(),
    ));
    let auth = [("Authorization", "Bearer warm")];
    let json_auth = [
        ("Authorization", "Bearer warm"),
        ("Content-Type", "application/json"),
    ];
    let hash = torrent.info_hash().as_string();
    let route = format!("/api/v1/torrents/{hash}/files/0/prebuffer");
    let problem = |r: &Resp| -> String {
        assert_eq!(r.header("content-type"), Some("application/problem+json"));
        let body: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
        body["type"].as_str().unwrap().to_owned()
    };

    // Management auth, and nothing to poll before a session starts.
    assert_eq!(request(addr, "POST", &route, &[]).await.status, 401);
    // A JSON content type is required, even for an empty body: a cross-site
    // form or text/plain POST (CORS-simple) must not start a download.
    for headers in [
        &auth[..],
        &[
            ("Authorization", "Bearer warm"),
            ("Content-Type", "text/plain"),
        ],
        &[
            ("Authorization", "Bearer warm"),
            ("Content-Type", "application/x-www-form-urlencoded"),
        ],
    ] {
        let r = request_with_body(addr, "POST", &route, headers, b"{}").await;
        assert_eq!(r.status, 415, "{headers:?}");
        assert_eq!(problem(&r), "urn:seedpipe:problem:unsupported-media-type");
    }
    assert!(torrent.prebuffer_peek(seedpipe_types::FileIdx(0)).is_none());
    let none = request(addr, "GET", &route, &auth).await;
    assert_eq!(none.status, 404);
    assert_eq!(problem(&none), "urn:seedpipe:problem:prebuffer-not-found");

    // Bad requests.
    for body in [
        &b"{"[..],
        b"{\"seconds\":-1}",
        b"{\"seconds\":\"fast\"}",
        b"{\"seconds\":\"\"}",
        b"{\"bogus\":1}",
        b"{\"start_bytes\":3145728}",
    ] {
        let r = request_with_body(addr, "POST", &route, &json_auth, body).await;
        assert_eq!(r.status, 400, "{}", String::from_utf8_lossy(body));
        assert_eq!(
            problem(&r),
            "urn:seedpipe:problem:invalid-prebuffer-request"
        );
    }
    let missing_file = format!("/api/v1/torrents/{hash}/files/9/prebuffer");
    let r = request(addr, "POST", &missing_file, &json_auth).await;
    assert_eq!(r.status, 404);
    assert_eq!(problem(&r), "urn:seedpipe:problem:file-not-found");
    let missing_torrent = format!("/api/v1/torrents/{}/files/0/prebuffer", "0".repeat(40));
    let r = request(addr, "POST", &missing_torrent, &json_auth).await;
    assert_eq!(r.status, 404);
    assert_eq!(problem(&r), "urn:seedpipe:problem:torrent-not-found");

    // An empty JSON-typed body starts a session with the defaults.
    let started = request(addr, "POST", &route, &json_auth).await;
    assert_eq!(started.status, 200);
    assert_eq!(started.header("cache-control"), Some("no-store"));
    let started: serde_json::Value = serde_json::from_slice(&started.body).unwrap();
    assert_eq!(started["file_index"], 0);
    assert_eq!(started["start_bytes"], 0);
    let target = started["target_bytes"].as_u64().unwrap();
    assert!((1 << 20..=3 << 20).contains(&target), "{started}");
    assert!(started["percent"].as_u64().unwrap() <= 100);
    for key in ["needed_bytes_per_sec", "eta_ms"] {
        assert!(started.get(key).is_some(), "{key} missing: {started}");
    }
    assert!(started["download_bytes_per_sec"].is_u64());
    // Missing seconds means Auto: its choice, or null while it measures.
    assert_eq!(started["auto"], true, "{started}");
    assert!(
        started["seconds"].is_null() || started["seconds"].as_f64() > Some(0.0),
        "{started}"
    );

    // It is a stream of the torrent, marked as a prebuffer.
    let status = request(
        addr,
        "GET",
        &format!("/api/v1/torrents/{hash}/status"),
        &auth,
    )
    .await;
    let status: serde_json::Value = serde_json::from_slice(&status.body).unwrap();
    let stream = &status["streams"][0];
    assert_eq!(stream["prebuffer"], true, "{status}");
    assert!(
        ["unknown", "ok", "marginal", "too_slow"].contains(&stream["health"].as_str().unwrap())
    );
    assert!(stream.get("needed_bytes_per_sec").is_some());
    assert!(stream.get("buffer_seconds").is_some());

    // Polling reaches the target.
    let done = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let r = request(addr, "GET", &route, &auth).await;
            assert_eq!(r.status, 200);
            let body: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
            if body["ready"] == true {
                break body;
            }
            assert!(body["percent"].as_u64().unwrap() < 100);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(done["percent"], 100);
    assert_eq!(done["ready_bytes"], done["target_bytes"]);
    assert_eq!(done["eta_ms"], serde_json::Value::Null);

    // Health in the summaries, the daemon counts and the metrics.
    let list = request(addr, "GET", "/api/v1/torrents", &auth).await;
    let list: serde_json::Value = serde_json::from_slice(&list.body).unwrap();
    assert!(list[0]["health"].is_string(), "{list}");
    let daemon = request(addr, "GET", "/api/v1/status", &auth).await;
    let daemon: serde_json::Value = serde_json::from_slice(&daemon.body).unwrap();
    assert_eq!(daemon["streams"]["slow"], 0);
    let metrics = request(addr, "GET", "/metrics", &auth).await;
    let metrics = String::from_utf8(metrics.body).unwrap();
    assert!(metrics.contains("\nseedpipe_streams_slow 0\n"));
    // The prebuffer is no player stream.
    assert!(
        metrics.contains("\nseedpipe_streams_active 0\n"),
        "{metrics}"
    );
    let value = |name: &str| {
        metrics
            .lines()
            .find_map(|line| {
                line.strip_prefix(name)?
                    .strip_prefix(' ')?
                    .parse::<u64>()
                    .ok()
            })
            .unwrap()
    };
    assert!(value("seedpipe_downloaded_bytes_total") > 0);
    assert!(value("seedpipe_pieces_verified_total") > 0);
    assert_eq!(value("seedpipe_prebuffers_active"), 1, "{metrics}");
    assert!(metrics.contains("\nseedpipe_stream_opens_total{kind=\"prebuffer\"} 1\n"));
    // A prebuffer serves no player.
    assert_eq!(value("seedpipe_stream_served_bytes_total"), 0, "{metrics}");
    assert_eq!(daemon["streams"]["prebuffers"], 1);

    // A second POST refreshes the same session and may move it.
    let moved = request_with_body(
        addr,
        "POST",
        &route,
        &json_auth,
        b"{\"start_bytes\":65536,\"seconds\":2.5}",
    )
    .await;
    assert_eq!(moved.status, 200);
    let moved: serde_json::Value = serde_json::from_slice(&moved.body).unwrap();
    assert_eq!(moved["start_bytes"], 65536);
    assert_eq!(moved["auto"], false, "{moved}");
    assert_eq!(moved["seconds"], 2.5, "{moved}");
    // "auto" in any case turns it back to Auto.
    let auto = request_with_body(addr, "POST", &route, &json_auth, b"{\"seconds\":\"AUTO\"}").await;
    assert_eq!(auto.status, 200);
    let auto: serde_json::Value = serde_json::from_slice(&auto.body).unwrap();
    assert_eq!(auto["auto"], true, "{auto}");

    // DELETE ends it; deleting again still succeeds.
    assert_eq!(request(addr, "DELETE", &route, &auth).await.status, 204);
    assert_eq!(request(addr, "GET", &route, &auth).await.status, 404);
    assert_eq!(request(addr, "DELETE", &route, &auth).await.status, 204);
    assert_eq!(
        request(addr, "DELETE", &missing_file, &auth).await.status,
        404
    );
    engine.shutdown().await;
}

/// `POST /api/v1/shutdown` is management: it needs the token, calls the host's
/// hook once per request and answers 202; a host without a hook answers 501.
#[tokio::test]
async fn shutdown_calls_the_host_hook_or_reports_unsupported() {
    use std::sync::{Arc, atomic::AtomicUsize};
    let engine = Engine::start(EngineConfig {
        dht: false,
        upnp: false,
        ..EngineConfig::default()
    })
    .await;
    let auth: Arc<dyn seedpipe_httpd::Authenticator> =
        Arc::new(seedpipe_httpd::TokenAuth::new("k"));
    let calls = Arc::new(AtomicUsize::new(0));
    let serve = |hook: Option<seedpipe_httpd::Restart>| {
        let (engine, auth) = (engine.clone(), auth.clone());
        async move {
            let mut settings = seedpipe_httpd::SettingsService::new(
                None,
                engine.config().clone(),
                Default::default(),
                None,
            );
            if let Some(hook) = hook {
                settings = settings.with_shutdown(hook);
            }
            let app = seedpipe_httpd::with_settings_api(
                seedpipe_httpd::router_with(engine.clone(), auth.clone()),
                engine,
                auth,
                Arc::new(settings),
            );
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(seedpipe_httpd::serve_router(
                app,
                listener,
                std::future::pending(),
            ));
            addr
        }
    };
    let counter = calls.clone();
    let addr = serve(Some(Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    })))
    .await;
    let token = [("Authorization", "Bearer k")];
    assert_eq!(
        request(addr, "POST", "/api/v1/shutdown", &[]).await.status,
        401
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        request(addr, "POST", "/api/v1/shutdown", &token)
            .await
            .status,
        202
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let addr = serve(None).await;
    let unsupported = request(addr, "POST", "/api/v1/shutdown", &token).await;
    assert_eq!(unsupported.status, 501);
    assert!(String::from_utf8_lossy(&unsupported.body).contains("shutdown-unsupported"));
    engine.shutdown().await;
}

/// A peer port the engine could not bind is reported, and restarting (which
/// would fail the same way) is not asked for, whether the engine fell back to
/// a free port or found none.
#[tokio::test]
async fn settings_report_an_unbindable_peer_port_without_requiring_restart() {
    let taken = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    // TEST-NET-1 is not on this host, so nothing binds there.
    let unbound = std::net::SocketAddr::from(([192, 0, 2, 1], 6881));
    for (listen, fallback) in [(taken.local_addr().unwrap(), true), (unbound, false)] {
        let cfg = EngineConfig {
            dht: false,
            upnp: false,
            listen: Some(listen),
            ..EngineConfig::default()
        };
        let engine = Engine::start(cfg.clone()).await;
        assert_eq!(engine.peer_port() != 0, fallback, "{listen}");
        assert_ne!(engine.peer_port(), listen.port());
        assert!(engine.listen_error().is_some());
        let store: std::sync::Arc<dyn seedpipe_engine::MetaStore> =
            std::sync::Arc::new(seedpipe_engine::MemStore::default());
        let service = std::sync::Arc::new(seedpipe_httpd::SettingsService::new(
            Some(store),
            cfg,
            Default::default(),
            None,
        ));
        let view = service.view(&engine).await;
        assert!(!view.restart_required, "{listen}");
        assert!(view.bt_port_error.is_some());
        assert_eq!(view.running.bt_port, Some(engine.peer_port()));
        engine.shutdown().await;
    }
}

/// The settings routes over `store`, with `locked` fields.
async fn serve_settings(
    engine: &Engine,
    store: std::sync::Arc<dyn seedpipe_engine::MetaStore>,
    defaults: EngineConfig,
    locked: seedpipe_engine::Locked,
) -> std::net::SocketAddr {
    let auth: std::sync::Arc<dyn seedpipe_httpd::Authenticator> =
        std::sync::Arc::new(seedpipe_httpd::NoAuth);
    let app = seedpipe_httpd::with_settings_api(
        seedpipe_httpd::router_with(engine.clone(), auth.clone()),
        engine.clone(),
        auth,
        std::sync::Arc::new(seedpipe_httpd::SettingsService::new(
            Some(store),
            defaults,
            locked,
            None,
        )),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(seedpipe_httpd::serve_router(
        app,
        listener,
        std::future::pending(),
    ));
    addr
}

/// A value for a field a launch option fixes is ignored, as the API says, even
/// out of range: a client that sends back what it read (a launch value may lie
/// outside the saved range) can still change the other fields.
#[tokio::test]
async fn a_locked_field_never_blocks_a_settings_save() {
    let cfg = EngineConfig {
        dht: false,
        upnp: false,
        ..EngineConfig::default()
    };
    let engine = Engine::start(cfg.clone()).await;
    let store = std::sync::Arc::new(seedpipe_engine::MemStore::default());
    let locked = seedpipe_engine::Locked {
        cache: true,
        ..Default::default()
    };
    let addr = serve_settings(&engine, store.clone(), cfg, locked).await;
    let json = [("Content-Type", "application/json")];
    let put =
        async |body: &[u8]| request_with_body(addr, "PUT", "/api/v1/settings", &json, body).await;
    let saved = put(br#"{"cache_mib":8,"upload_limit_kib":512}"#).await;
    assert_eq!(
        saved.status,
        200,
        "{}",
        String::from_utf8_lossy(&saved.body)
    );
    let view: serde_json::Value = serde_json::from_slice(&saved.body).unwrap();
    assert!(view["saved"]["cache_mib"].is_null(), "{view}");
    assert_eq!(view["running"]["upload_limit_kib"], 512, "{view}");
    // A free field is still checked.
    let refused = put(br#"{"peers":0}"#).await;
    assert_eq!(refused.status, 422);
    engine.shutdown().await;
}

/// PATCH changes only the fields it names, as the TV app's save does: a client
/// that read the settings before another saved does not undo that save.
#[tokio::test]
async fn a_settings_patch_keeps_the_fields_it_does_not_name() {
    let cfg = EngineConfig {
        dht: false,
        upnp: false,
        ..EngineConfig::default()
    };
    let engine = Engine::start(cfg.clone()).await;
    let store = std::sync::Arc::new(seedpipe_engine::MemStore::default());
    let addr = serve_settings(&engine, store, cfg, Default::default()).await;
    let json = [("Content-Type", "application/json")];
    let send = async |method: &str, body: &[u8]| {
        request_with_body(addr, method, "/api/v1/settings", &json, body).await
    };
    let r = send(
        "PUT",
        br#"{"cache_mib":96,"upload_limit_kib":64,"peers":40}"#,
    )
    .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let r = send("PATCH", br#"{"download_limit_kib":512,"peers":null}"#).await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let view: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
    let saved = &view["saved"];
    assert_eq!(saved["cache_mib"], 96, "{view}");
    assert_eq!(saved["upload_limit_kib"], 64, "{view}");
    assert_eq!(saved["download_limit_kib"], 512, "{view}");
    assert!(saved["peers"].is_null(), "null is the default: {view}");
    assert_eq!(
        view["running"]["download_limit_kib"], 512,
        "applies at once"
    );
    // Nothing named, nothing changed.
    let r = send("PATCH", b"{}").await;
    let view: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
    assert_eq!(view["saved"]["cache_mib"], 96, "{view}");
    for bad in [
        &br#"{"colour":"red"}"#[..],
        b"[]",
        b"7",
        br#"{"peers":"many"}"#,
    ] {
        let r = send("PATCH", bad).await;
        assert_eq!(r.status, 400, "{}", String::from_utf8_lossy(bad));
    }
    let r = send("PATCH", br#"{"peers":0}"#).await;
    assert_eq!(r.status, 422);
    engine.shutdown().await;
}

/// A cache burst at or under the cache is off, whatever its size: moving
/// between two such sizes changes nothing, so no restart is asked for.
#[tokio::test]
async fn settings_need_a_restart_only_for_what_the_engine_would_do_differently() {
    let cfg = EngineConfig {
        dht: false,
        upnp: false,
        cache_bytes: 64 << 20,
        cache_burst_bytes: 0,
        ..EngineConfig::default()
    };
    let engine = Engine::start(cfg.clone()).await;
    let store = std::sync::Arc::new(seedpipe_engine::MemStore::default());
    let addr = serve_settings(&engine, store, cfg, Default::default()).await;
    let json = [("Content-Type", "application/json")];
    for (body, restart) in [
        (r#"{"cache_burst_mib":32}"#, false),
        (r#"{"cache_burst_mib":64}"#, false),
        (r#"{"cache_burst_mib":128}"#, true),
        (r#"{"cache_mib":32,"cache_burst_mib":64}"#, true),
        (r#"{"upload_limit_kib":64}"#, false),
        (r#"{}"#, false),
    ] {
        let r = request_with_body(addr, "PUT", "/api/v1/settings", &json, body.as_bytes()).await;
        let view: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
        assert_eq!(view["restart_required"], restart, "{body}: {view}");
    }
    engine.shutdown().await;
}

fn settings_service(cfg: EngineConfig) -> std::sync::Arc<seedpipe_httpd::SettingsService> {
    std::sync::Arc::new(seedpipe_httpd::SettingsService::new(
        Some(std::sync::Arc::new(seedpipe_engine::MemStore::default())),
        cfg,
        Default::default(),
        None,
    ))
}

/// A client that disconnects while its settings are being saved leaves nothing
/// half done: what was saved also applies to the running engine.
#[tokio::test]
async fn a_settings_save_applies_though_its_client_went_away() {
    let cfg = EngineConfig {
        dht: false,
        upnp: false,
        ..EngineConfig::default()
    };
    let engine = Engine::start(cfg.clone()).await;
    let service = settings_service(cfg);
    let limited = seedpipe_engine::EngineSettings {
        upload_limit_kib: Some(64),
        ..Default::default()
    };
    // Poll once, which starts the save, then drop the call.
    drop(futures::FutureExt::now_or_never(
        service.save(&engine, limited),
    ));
    tokio::time::timeout(Duration::from_secs(5), async {
        while engine.rate_limits() != (0, 64 << 10) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the limit applies");
    assert_eq!(service.saved().await, limited);
    engine.shutdown().await;
}

/// Saves from several clients at once (the console and the TV's screen) each
/// keep what the others changed, and the engine ends up with the limits saved.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_settings_saves_do_not_undo_each_other() {
    use seedpipe_engine::EngineSettings;
    let cfg = EngineConfig {
        dht: false,
        upnp: false,
        ..EngineConfig::default()
    };
    let engine = Engine::start(cfg.clone()).await;
    let service = settings_service(cfg);
    let start = std::sync::Arc::new(std::sync::Barrier::new(4));
    let clients: Vec<_> = (0..4)
        .map(|client| {
            let (service, engine, start) = (service.clone(), engine.clone(), start.clone());
            std::thread::spawn(move || {
                start.wait();
                for n in 1..=200 {
                    let edit = |saved: EngineSettings| match client {
                        0 => EngineSettings {
                            cache_mib: Some(16 + n),
                            ..saved
                        },
                        1 => EngineSettings {
                            stall_timeout_secs: Some(11 + n),
                            ..saved
                        },
                        2 => EngineSettings {
                            upload_limit_kib: Some(16 + n),
                            ..saved
                        },
                        _ => EngineSettings {
                            upload_limit_kib: Some(1000 + n),
                            ..saved
                        },
                    };
                    service.update_blocking(&engine, edit).unwrap();
                }
            })
        })
        .collect();
    for client in clients {
        client.join().unwrap();
    }
    let saved = service.saved().await;
    assert_eq!(saved.cache_mib, Some(216));
    assert_eq!(saved.stall_timeout_secs, Some(211));
    let limit = saved.upload_limit_kib.map(|kib| u64::from(kib) << 10);
    assert_eq!(limit, Some(engine.rate_limits().1), "saved and running");
    engine.shutdown().await;
}

/// Behind a SOCKS5 proxy the engine never listens for peers, uses no DHT and
/// asks no router. A fixed port is then nothing to restart for, and the status
/// reports the services in use, not the switches.
#[cfg(feature = "proxy")]
#[tokio::test]
async fn a_proxy_leaves_nothing_pending_and_status_reports_what_runs() {
    let proxy = seedpipe_wire::Socks5Proxy::parse("socks5://127.0.0.1:9").unwrap();
    let cfg = EngineConfig {
        listen: Some(std::net::SocketAddr::from(([127, 0, 0, 1], 51413))),
        egress: Some(seedpipe_wire::Egress::Socks5(proxy)),
        ..EngineConfig::default()
    };
    let engine = Engine::start(cfg.clone()).await;
    let store = std::sync::Arc::new(seedpipe_engine::MemStore::default());
    let addr = serve_settings(&engine, store, cfg, Default::default()).await;
    let view = request(addr, "GET", "/api/v1/settings", &[]).await;
    let view: serde_json::Value = serde_json::from_slice(&view.body).unwrap();
    assert_eq!(view["restart_required"], false, "{view}");
    assert_eq!(view["running"]["bt_port"], 0, "{view}");
    let status = request(addr, "GET", "/api/v1/status", &[]).await;
    let status: serde_json::Value = serde_json::from_slice(&status.body).unwrap();
    for service in ["dht", "lsd", "upnp", "natpmp"] {
        assert_eq!(status["network"][service], false, "{service}: {status}");
    }
    assert_eq!(status["network"]["public_trackers"], true, "over HTTP");
    engine.shutdown().await;
}

/// A mark with only a byte offset (VLC reports nothing) and a duration read from
/// the container header lists an estimated resume time; a player's report is not
/// an estimate; an offset without any duration lists no time.
#[tokio::test]
async fn files_list_an_estimated_resume_time_from_the_container_duration() {
    use seedpipe_engine::{MemStore, MetaStore, Resume, TorrentRecord};
    let fx = Fixture::new(64 * 1024, &[1000 << 10, 2000 << 10, 4096], 93);
    let mut record = TorrentRecord::from_meta(&fx.meta(), 1);
    record.resume = vec![
        Resume {
            file: 0,
            offset: 250 << 10,
            at: 2,
            container_duration_ms: Some(4_000_000),
            ..Resume::default()
        },
        Resume {
            file: 1,
            offset: 10,
            at: 3,
            position_ms: Some(65_000),
            container_duration_ms: Some(0),
            ..Resume::default()
        },
        Resume {
            file: 2,
            offset: 2048,
            at: 4,
            ..Resume::default()
        },
    ];
    let store = std::sync::Arc::new(MemStore::default());
    store.save_meta(&record, &fx.meta_info).unwrap();
    let eng = Engine::start_with_store(
        EngineConfig {
            dht: false,
            upnp: false,
            ..EngineConfig::default()
        },
        store,
    )
    .await;
    assert_eq!(eng.restore().await.unwrap(), 1);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let e = eng.clone();
    tokio::spawn(async move {
        let _ = seedpipe_httpd::serve(e, listener, std::future::pending()).await;
    });
    let files = request(
        addr,
        "GET",
        &format!("/api/v1/torrents/{}/files", fx.info_hash.as_string()),
        &[],
    )
    .await;
    assert_eq!(files.status, 200);
    let files: serde_json::Value = serde_json::from_slice(&files.body).unwrap();
    let vlc = &files[0];
    assert_eq!(vlc["resume_offset"], 250 << 10);
    assert_eq!(vlc["resume_position_ms"], 1_000_000);
    assert_eq!(vlc["resume_estimated"], true);
    assert_eq!(vlc["duration_ms"], 4_000_000);
    assert!(vlc.get("resume_duration_ms").is_none());
    let reported = &files[1];
    assert_eq!(reported["resume_position_ms"], 65_000);
    assert_eq!(reported["resume_estimated"], false);
    assert!(reported.get("duration_ms").is_none(), "none in the header");
    let unknown = &files[2];
    assert_eq!(unknown["resume_offset"], 2048);
    for field in ["resume_position_ms", "resume_estimated", "duration_ms"] {
        assert!(unknown.get(field).is_none(), "{field}");
    }
    eng.shutdown().await;
}

#[tokio::test]
async fn continue_watching_lists_unfinished_marks_newest_first() {
    use seedpipe_engine::{MemStore, MetaStore, Resume, TorrentCategory, TorrentRecord};
    let a = Fixture::new(64 * 1024, &[1000 << 10, 2000 << 10, 4096], 93);
    let b = Fixture::new(64 * 1024, &[3000 << 10], 94);
    let mut first = TorrentRecord::from_meta(&a.meta(), 1);
    first.resume = vec![
        // VLC: an offset and the container's duration, 25% in.
        Resume {
            file: 0,
            offset: 250 << 10,
            at: 5,
            container_duration_ms: Some(4_000_000),
            ..Resume::default()
        },
        // 99.5% of the bytes: finished, so not listed.
        Resume {
            file: 1,
            offset: 1990 << 10,
            at: 9,
            ..Resume::default()
        },
        // Half the bytes, no time.
        Resume {
            file: 2,
            offset: 2048,
            at: 1,
            ..Resume::default()
        },
    ];
    let mut second = TorrentRecord::from_meta(&b.meta(), 1);
    second.details.title = Some("A Film".into());
    second.details.category = TorrentCategory::Movie;
    second.details.poster_url = Some("https://example.com/p.jpg".into());
    second.resume = vec![Resume {
        file: 0,
        offset: 300 << 10,
        at: 7,
        position_ms: Some(60_000),
        duration_ms: Some(3_000_000),
        ..Resume::default()
    }];
    let store = std::sync::Arc::new(MemStore::default());
    store.save_meta(&first, &a.meta_info).unwrap();
    store.save_meta(&second, &b.meta_info).unwrap();
    let eng = Engine::start_with_store(
        EngineConfig {
            dht: false,
            upnp: false,
            ..EngineConfig::default()
        },
        store,
    )
    .await;
    assert_eq!(eng.restore().await.unwrap(), 2);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let e = eng.clone();
    tokio::spawn(async move {
        let _ = seedpipe_httpd::serve(e, listener, std::future::pending()).await;
    });
    let list = |path: &'static str| async move {
        let resp = request(addr, "GET", path, &[]).await;
        assert_eq!(resp.status, 200, "{path}");
        serde_json::from_slice::<serde_json::Value>(&resp.body).unwrap()
    };
    let all = list("/api/v1/resume").await;
    let order: Vec<_> = all
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["info_hash"].as_str().unwrap().to_owned(),
                e["file_index"].as_u64().unwrap(),
            )
        })
        .collect();
    let (ha, hb) = (a.info_hash.as_string(), b.info_hash.as_string());
    assert_eq!(order, [(hb.clone(), 0), (ha.clone(), 0), (ha.clone(), 2)]);

    let film = &all[0];
    assert_eq!(film["display_title"], "A Film");
    assert_eq!(film["title"], "A Film");
    assert_eq!(film["category"], "movie");
    assert_eq!(film["poster_url"], "https://example.com/p.jpg");
    assert_eq!(film["torrent_files"], 1);
    assert_eq!(film["size_bytes"], 3000 << 10);
    assert_eq!(film["resume_at"], 7);
    assert_eq!(film["resume_position_ms"], 60_000);
    assert_eq!(film["resume_estimated"], false);
    assert_eq!(film["duration_ms"], 3_000_000);
    assert_eq!(film["percent"], 2);
    assert_eq!(
        film["stream"].as_str().unwrap(),
        format!("/stream/{hb}/0/{}", film["file_name"].as_str().unwrap())
    );

    let vlc = &all[1];
    assert_eq!(vlc["display_title"], vlc["name"]);
    assert!(vlc.get("title").is_none());
    assert_eq!(vlc["torrent_files"], 3);
    assert_eq!(vlc["resume_offset"], 250 << 10);
    assert_eq!(vlc["resume_position_ms"], 1_000_000);
    assert_eq!(vlc["resume_estimated"], true);
    assert_eq!(vlc["duration_ms"], 4_000_000);
    assert_eq!(vlc["percent"], 25);

    let bytes_only = &all[2];
    assert_eq!(bytes_only["percent"], 50);
    for field in ["resume_position_ms", "resume_estimated", "duration_ms"] {
        assert!(bytes_only.get(field).is_none(), "{field}");
    }

    // The limit keeps the newest; above the maximum it is capped, not refused.
    assert_eq!(
        list("/api/v1/resume?limit=1")
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        list("/api/v1/resume?limit=0")
            .await
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        list("/api/v1/resume?limit=1000")
            .await
            .as_array()
            .unwrap()
            .len(),
        3
    );
    let bad = request(addr, "GET", "/api/v1/resume?limit=lots", &[]).await;
    assert_eq!(bad.status, 400);
    assert!(String::from_utf8_lossy(&bad.body).contains("invalid-limit"));

    // Forgetting a file (the existing per-file DELETE) drops it from the list.
    let forget = request(
        addr,
        "DELETE",
        &format!("/api/v1/torrents/{ha}/files/0/resume"),
        &[],
    )
    .await;
    assert_eq!(forget.status, 204);
    let left = list("/api/v1/resume").await;
    assert_eq!(left.as_array().unwrap().len(), 2);
    assert_eq!(left[1]["file_index"], 2);
    eng.shutdown().await;
}

/// N5, CORE-2: a torrent whose actor kept panicking is reported as failed, not
/// as busy: retrying a prebuffer or a stream would never help.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_torrent_is_reported_failed_not_busy() {
    let fx = Fixture::new(64 * 1024, &[256 * 1024], 97);
    let eng = Engine::start(EngineConfig {
        dht: false,
        listen: None,
        upnp: false,
        hash_threads: Some(1),
        ..EngineConfig::default()
    })
    .await;
    let torrent = eng.add(fx.meta(), AddOptions::default()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let e = eng.clone();
    tokio::spawn(async move {
        let _ = seedpipe_httpd::serve(e, listener, std::future::pending()).await;
    });
    for _ in 0..4 {
        let before = eng.metrics().actor_panics.load(Ordering::Relaxed);
        torrent.inject_actor_panic();
        tokio::time::timeout(Duration::from_secs(5), async {
            while eng.metrics().actor_panics.load(Ordering::Relaxed) == before {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the panic was not counted");
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        while torrent.failure().is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the torrent never failed");

    let hash = torrent.info_hash().as_string();
    let route = format!("/api/v1/torrents/{hash}/files/0/prebuffer");
    let json = [("Content-Type", "application/json")];
    for r in [
        request(addr, "POST", &route, &json).await,
        request(addr, "GET", &route, &[]).await,
    ] {
        assert_eq!(r.status, 500);
        assert_eq!(r.header("retry-after"), None);
        let body: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
        assert_eq!(body["type"], "urn:seedpipe:problem:torrent-failed");
    }
    assert_eq!(
        request(addr, "GET", &path(&torrent, 0), &[]).await.status,
        500
    );
    let summary = request(addr, "GET", &format!("/api/v1/torrents/{hash}"), &[]).await;
    let summary: serde_json::Value = serde_json::from_slice(&summary.body).unwrap();
    assert!(
        summary["error"]
            .as_str()
            .unwrap()
            .contains("injected actor panic"),
        "{summary}"
    );
    let status = request(addr, "GET", &format!("/api/v1/torrents/{hash}/status"), &[]).await;
    assert_eq!(status.status, 200);
    let status: serde_json::Value = serde_json::from_slice(&status.body).unwrap();
    assert_eq!(status["state"], "failed", "{status}");
    assert!(
        status["error"]
            .as_str()
            .unwrap()
            .contains("injected actor panic")
    );
    eng.shutdown().await;
}

/// X3: a sidecar SRT is listed with its video, served as WebVTT under the
/// same credential rules as the stream, and named in the playlist for VLC.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sidecar_subtitles_are_listed_served_as_webvtt_and_in_the_playlist() {
    let video = support::pattern(40_000, 5);
    let srt = b"1\r\n00:00:01,000 --> 00:00:02,500\r\n<i>Hi</i> & bye\r\n\r\n".to_vec();
    let ass = b"[Script Info]\n".to_vec();
    let named: Vec<(String, u64)> = [
        ("Movie.mkv", video.len()),
        ("Movie.en.srt", srt.len()),
        ("Movie.ass", ass.len()),
    ]
    .iter()
    .map(|(n, l)| (n.to_string(), *l as u64))
    .collect();
    let fx = Fixture::with_data(16 * 1024, &named, [video, srt, ass].concat());
    let peers = vec![seeder(&fx, Faults::default()).await];
    let eng = Engine::start(EngineConfig::default()).await;
    let t = eng
        .add(
            fx.meta(),
            AddOptions {
                peers,
                ..AddOptions::default()
            },
        )
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = seedpipe_httpd::router_with(
        eng.clone(),
        std::sync::Arc::new(seedpipe_httpd::TokenAuth::new("k")),
    );
    tokio::spawn(async move {
        let _ = seedpipe_httpd::serve_router(app, listener, std::future::pending()).await;
    });
    let ih = t.info_hash().as_string();
    let bearer = [("Authorization", "Bearer k")];
    let files = request(
        addr,
        "GET",
        &format!("/api/v1/torrents/{ih}/files"),
        &bearer,
    )
    .await;
    assert_eq!(files.status, 200);
    let files: serde_json::Value = serde_json::from_slice(&files.body).unwrap();
    let vtt = format!("/stream/{ih}/1.vtt");
    // ASS is listed with its plain stream path (players render it; it does
    // not convert), first since it is named like the video.
    let ass_path = format!("/stream/{ih}/2/Movie.ass");
    assert_eq!(
        files[0]["subtitles"],
        serde_json::json!([
            {"file": 2, "lang": null, "label": "Subtitles (ASS)", "format": "ass", "url": ass_path},
            {"file": 1, "lang": "en", "label": "English", "format": "srt", "url": vtt}
        ])
    );
    assert!(files[1].get("subtitles").is_none() && files[2].get("subtitles").is_none());

    let expected = "WEBVTT\n\n00:00:01.000 --> 00:00:02.500\n<i>Hi</i> &amp; bye\n";
    assert_eq!(
        request(addr, "GET", &vtt, &[]).await.status,
        401,
        "behind auth like the stream"
    );
    let got = request(addr, "GET", &vtt, &bearer).await;
    assert_eq!(got.status, 200);
    assert_eq!(got.header("content-type"), Some("text/vtt; charset=utf-8"));
    assert_eq!(got.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(String::from_utf8(got.body).unwrap(), expected);
    // HEAD checks the file and reads nothing.
    let head = request(addr, "HEAD", &vtt, &bearer).await;
    assert_eq!(head.status, 200);
    assert_eq!(head.header("content-type"), Some("text/vtt; charset=utf-8"));
    assert!(head.body.is_empty());
    // Only SRT and WebVTT convert.
    for other in ["0.vtt", "2.vtt", "9.vtt", "x.vtt"] {
        let r = request(addr, "GET", &format!("/stream/{ih}/{other}"), &bearer).await;
        assert_eq!(r.status, 404, "{other}");
    }

    // The playlist's signed credential covers the subtitle too.
    let json = [
        ("Authorization", "Bearer k"),
        ("Content-Type", "application/json"),
    ];
    let link = request_with_body(
        addr,
        "POST",
        &format!("/api/v1/torrents/{ih}/playback"),
        &json,
        b"{}",
    )
    .await;
    let link: serde_json::Value = serde_json::from_slice(&link.body).unwrap();
    let playlist = link["path"].as_str().unwrap();
    let (_, credential) = playlist.split_once('?').unwrap();
    // VLC's one subtitle: the viewer's language, else the one named like the video.
    let body = String::from_utf8(request(addr, "GET", playlist, &[]).await.body).unwrap();
    assert!(
        body.contains(&format!(
            "#EXTVLCOPT:sub-file=http://{addr}{ass_path}?{credential}\n"
        )),
        "{body}"
    );
    let english = [("Accept-Language", "en-GB,en;q=0.8")];
    let body = String::from_utf8(request(addr, "GET", playlist, &english).await.body).unwrap();
    let lines: Vec<&str> = body.lines().collect();
    let sub_line = format!("#EXTVLCOPT:sub-file=http://{addr}{vtt}?{credential}");
    assert_eq!(lines[1], "#EXTINF:-1,Movie.mkv");
    assert_eq!(lines[2], sub_line, "{body}");
    assert!(
        lines[3].ends_with(&format!("/Movie.mkv?{credential}")),
        "{body}"
    );
    let got = request(addr, "GET", &format!("{vtt}?{credential}"), &[]).await;
    assert_eq!(got.status, 200);
    assert_eq!(String::from_utf8(got.body).unwrap(), expected);
    // A credential for the video alone does not open its subtitle.
    let video_link = request_with_body(
        addr,
        "POST",
        &format!("/api/v1/torrents/{ih}/playback"),
        &json,
        br#"{"file":0}"#,
    )
    .await;
    let video_link: serde_json::Value = serde_json::from_slice(&video_link.body).unwrap();
    let (_, video_credential) = video_link["path"]
        .as_str()
        .unwrap()
        .split_once('?')
        .unwrap();
    let r = request(addr, "GET", &format!("{vtt}?{video_credential}"), &[]).await;
    assert_eq!(r.status, 401);
    // A whole-torrent credential (what the TV app signs subtitles with) opens
    // every listed url as it is, ASS included; so does one for the subtitle.
    let got = request(addr, "GET", &format!("{ass_path}?{credential}"), &[]).await;
    assert_eq!((got.status, got.body), (200, b"[Script Info]\n".to_vec()));
    let sub_link = request_with_body(
        addr,
        "POST",
        &format!("/api/v1/torrents/{ih}/playback"),
        &json,
        br#"{"file":1}"#,
    )
    .await;
    let sub_link: serde_json::Value = serde_json::from_slice(&sub_link.body).unwrap();
    let (_, sub_credential) = sub_link["path"].as_str().unwrap().split_once('?').unwrap();
    let got = request(addr, "GET", &format!("{vtt}?{sub_credential}"), &[]).await;
    assert_eq!(got.status, 200);
    assert_eq!(String::from_utf8(got.body).unwrap(), expected);
    eng.shutdown().await;
}

/// X16 (CDX-16): watched sticks through a later stream and leaves Continue
/// watching; only Forget or "mark unwatched" clears it.
#[tokio::test]
async fn watched_is_sticky_until_forgotten_or_unmarked() {
    use seedpipe_engine::{MemStore, MetaStore, Resume, TorrentRecord};
    let fx = Fixture::new(64 * 1024, &[1000 << 10, 2000 << 10], 95);
    let mut record = TorrentRecord::from_meta(&fx.meta(), 1);
    record.resume = vec![Resume {
        file: 1,
        offset: 500 << 10,
        at: 4,
        ..Resume::default()
    }];
    let store = std::sync::Arc::new(MemStore::default());
    store.save_meta(&record, &fx.meta_info).unwrap();
    let eng = Engine::start_with_store(
        EngineConfig {
            dht: false,
            upnp: false,
            ..EngineConfig::default()
        },
        store.clone(),
    )
    .await;
    assert_eq!(eng.restore().await.unwrap(), 1);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let e = eng.clone();
    tokio::spawn(async move {
        let _ = seedpipe_httpd::serve(e, listener, std::future::pending()).await;
    });
    let ih = fx.info_hash.as_string();
    let get = |path: String| async move {
        let r = request(addr, "GET", &path, &[]).await;
        assert_eq!(r.status, 200, "{path}");
        serde_json::from_slice::<serde_json::Value>(&r.body).unwrap()
    };
    let files = || get(format!("/api/v1/torrents/{ih}/files"));
    let resume = || get("/api/v1/resume".to_owned());
    let call = |method: &'static str, path: String| async move {
        request(addr, method, &path, &[]).await.status
    };
    let report = |file: u32, body: &'static [u8]| {
        let path = format!("/api/v1/torrents/{ih}/files/{file}/resume");
        async move {
            request_with_body(
                addr,
                "PUT",
                &path,
                &[("Content-Type", "application/json")],
                body,
            )
            .await
            .status
        }
    };
    let watched = |file: u32| format!("/api/v1/torrents/{ih}/files/{file}/watched");

    let before = files().await;
    assert_eq!(
        (&before[0]["watched"], &before[1]["watched"]),
        (&false.into(), &false.into())
    );
    assert!(before[0].get("watched_at").is_none());
    assert_eq!(resume().await.as_array().unwrap().len(), 1);

    // Mark the file in progress watched: its mark goes, so it leaves the list.
    assert_eq!(call("PUT", watched(1)).await, 204);
    let after = files().await;
    assert_eq!(after[1]["watched"], true);
    assert!(after[1]["watched_at"].as_u64().unwrap() > 1_000_000_000);
    assert!(after[1].get("resume_offset").is_none());
    assert_eq!(resume().await.as_array().unwrap().len(), 0);
    // Durable: in the store's record.
    assert!(
        store.load_all().unwrap().torrents[0]
            .watched_at(1)
            .is_some()
    );

    // A later stream part-way (a peek, a rewatch) keeps it watched and out of the list.
    assert_eq!(
        report(1, br#"{"position_ms":600000,"duration_ms":3600000}"#).await,
        204
    );
    let peeked = files().await;
    assert_eq!(
        (&peeked[1]["watched"], &peeked[1]["resume_in_progress"]),
        (&true.into(), &true.into())
    );
    assert_eq!(peeked[1]["watched_at"], after[1]["watched_at"]);
    assert_eq!(resume().await.as_array().unwrap().len(), 0);

    // Mark unwatched: the rewatch in progress comes back.
    assert_eq!(call("DELETE", watched(1)).await, 204);
    assert_eq!(files().await[1]["watched"], false);
    assert_eq!(resume().await[0]["file_index"], 1);

    // A player finishing a file marks it watched; Forget clears that too.
    assert_eq!(
        report(0, br#"{"position_ms":3590000,"duration_ms":3600000}"#).await,
        204
    );
    assert_eq!(files().await[0]["watched"], true);
    assert_eq!(
        call("DELETE", format!("/api/v1/torrents/{ih}/files/0/resume")).await,
        204
    );
    assert_eq!(files().await[0]["watched"], false);

    assert_eq!(call("PUT", watched(7)).await, 404);
    assert_eq!(
        call(
            "PUT",
            format!("/api/v1/torrents/{}/files/0/watched", "00".repeat(20))
        )
        .await,
        404
    );
    eng.shutdown().await;
}

/// Without a store there is nowhere to keep watched state.
#[tokio::test]
async fn watched_needs_persistence() {
    let fx = Fixture::new(64 * 1024, &[64 * 1024], 96);
    let eng = Engine::start(EngineConfig {
        dht: false,
        upnp: false,
        listen: None,
        ..EngineConfig::default()
    })
    .await;
    let t = eng.add(fx.meta(), AddOptions::default()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let e = eng.clone();
    tokio::spawn(async move {
        let _ = seedpipe_httpd::serve(e, listener, std::future::pending()).await;
    });
    let ih = t.info_hash().as_string();
    assert_eq!(
        request(
            addr,
            "PUT",
            &format!("/api/v1/torrents/{ih}/files/0/watched"),
            &[]
        )
        .await
        .status,
        409
    );
    let files = request(addr, "GET", &format!("/api/v1/torrents/{ih}/files"), &[]).await;
    let files: serde_json::Value = serde_json::from_slice(&files.body).unwrap();
    assert_eq!(files[0]["watched"], false);
    eng.shutdown().await;
}

// Exercise the actual TorrServer protocol over HTTP, using the same engine as
// the native API and deterministic synthetic file bytes (not fetched media).
const COMPAT_AUTH: &[(&str, &str)] = &[("Authorization", "Basic bGFtcGE6c2VjcmV0")];

async fn compat_listener(engine: &Engine) -> SocketAddr {
    compat_listener_with_key(engine, None).await
}

async fn compat_listener_with_key(engine: &Engine, key: Option<&str>) -> SocketAddr {
    use std::sync::Arc;
    let native: Arc<dyn seedpipe_httpd::Authenticator> =
        Arc::new(seedpipe_httpd::TokenAuth::new("native"));
    let conf = seedpipe_httpd::TorrServerAuth::new("lampa", "secret").unwrap();
    let conf = if let Some(key) = key {
        conf.with_player_key(key).unwrap()
    } else {
        conf
    };
    let router = seedpipe_httpd::with_torrserver(
        seedpipe_httpd::router_with(engine.clone(), native.clone()),
        engine.clone(),
        native,
        conf,
    );
    let router = seedpipe_httpd::with_cors(
        router,
        seedpipe_httpd::CorsOrigins::new(["https://lampa.example".to_owned()]).unwrap(),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(seedpipe_httpd::serve_router(
        router,
        listener,
        std::future::pending(),
    ));
    addr
}

async fn compat_json(addr: SocketAddr, route: &str, body: serde_json::Value) -> Resp {
    request_with_body(
        addr,
        "POST",
        &format!("/torrserver/{route}"),
        &[
            COMPAT_AUTH[0],
            // Lampa uses jQuery AJAX: a JSON string can have this content type.
            (
                "Content-Type",
                "application/x-www-form-urlencoded; charset=UTF-8",
            ),
        ],
        body.to_string().as_bytes(),
    )
    .await
}

fn resp_value(r: &Resp) -> serde_json::Value {
    assert!(
        (200..300).contains(&r.status),
        "{}: {}",
        r.status,
        String::from_utf8_lossy(&r.body)
    );
    serde_json::from_slice(&r.body).unwrap()
}

/// PidTor NextGen's direct client TorrServer path builds
/// `/stream?link=<magnet>&index=1&play`; it does not add to Seedpipe first.
/// Basic auth may register that magnet temporarily and stream the requested file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn torrserver_magnet_stream_accepts_pidtor_direct_link() {
    let fx = Fixture::new(64 * 1024, &[1024 * 1024], 197);
    let peer = seeder(&fx, Faults::default()).await;
    let tracker_addr = tracker(vec![peer]).await;
    let engine = Engine::start(EngineConfig {
        dht: false,
        upnp: false,
        listen: Some("127.0.0.1:0".parse().unwrap()),
        metadata_timeout: Duration::from_secs(60),
        ..EngineConfig::default()
    })
    .await;
    let addr = compat_listener(&engine).await;
    let magnet = format!(
        "magnet:?xt=urn:btih:{}&tr=http%3A%2F%2F{tracker_addr}%2Fannounce",
        fx.info_hash.as_string()
    );
    let link: String = url::form_urlencoded::byte_serialize(magnet.as_bytes()).collect();
    let path = format!("/torrserver/stream?link={link}&index=1&play");

    let denied = request(addr, "GET", &path, &[]).await;
    assert_eq!(denied.status, 401);
    assert!(
        engine.entry(&fx.info_hash).is_none(),
        "an unauthenticated request must not add the magnet"
    );

    let played = request(addr, "GET", &path, COMPAT_AUTH).await;
    assert_eq!(
        played.status,
        200,
        "{}",
        String::from_utf8_lossy(&played.body)
    );
    assert!(!played.truncated && played.body == *fx.data, "bytes differ");
    assert!(
        engine
            .get(&fx.info_hash)
            .is_some_and(|torrent| torrent.is_temporary()),
        "the stream shortcut keeps its PidTor magnet addition temporary"
    );

    // An info-hash-only stream URL still never registers a missing torrent.
    let unknown = "cd".repeat(20);
    let hash_only = format!("/torrserver/stream?link={unknown}&index=1&play");
    assert_eq!(
        request(addr, "GET", &hash_only, COMPAT_AUTH).await.status,
        404
    );
    let unknown_hash: seedpipe_wire::Id20 = unknown.parse().unwrap();
    assert!(engine.entry(&unknown_hash).is_none());
    engine.shutdown().await;
}

#[tokio::test]
async fn torrserver_lampa_flow_uses_native_reader_and_preserves_auth() {
    use seedpipe_engine::MemStore;
    use serde_json::json;
    use std::sync::Arc;
    let fx = Fixture::new(64 * 1024, &[512 * 1024, 1024 * 1024], 192);
    let engine = Engine::start_with_store(
        EngineConfig {
            dht: false,
            listen: None,
            cache_bytes: 32 << 20,
            ..EngineConfig::default()
        },
        Arc::new(MemStore::default()),
    )
    .await;
    let t = engine
        .add_link(
            &seedpipe_engine::Link::Torrent(
                [&b"d4:info"[..], fx.meta_info.as_slice(), &b"e"[..]].concat(),
            ),
            AddOptions {
                peers: vec![seeder(&fx, Faults::default()).await],
                ..AddOptions::default()
            },
        )
        .await
        .unwrap();
    let addr = compat_listener(&engine).await;
    let hash = t.info_hash().as_string();
    let native = [("Authorization", "Bearer native")];

    let unauthorized = request(addr, "GET", "/torrserver/echo", &[]).await;
    assert_eq!(unauthorized.status, 401);
    assert!(
        unauthorized
            .header("www-authenticate")
            .unwrap()
            .starts_with("Basic")
    );
    assert_eq!(
        request(addr, "GET", "/torrserver/echo", COMPAT_AUTH)
            .await
            .status,
        200
    );
    assert_eq!(
        request(addr, "GET", "/api/v1/torrents", COMPAT_AUTH)
            .await
            .status,
        401
    );
    assert_eq!(
        request(addr, "GET", "/api/v1/torrents", &native)
            .await
            .status,
        200
    );

    let cors = request(
        addr,
        "OPTIONS",
        "/torrserver/torrents",
        &[
            ("Origin", "https://lampa.example"),
            ("Access-Control-Request-Method", "POST"),
            (
                "Access-Control-Request-Headers",
                "authorization,content-type",
            ),
        ],
    )
    .await;
    assert!(
        (200..300).contains(&cors.status),
        "preflight {}",
        cors.status
    );
    assert_eq!(
        cors.header("access-control-allow-origin"),
        Some("https://lampa.example")
    );

    let untrusted = request_with_body(
        addr,
        "POST",
        "/torrserver/torrents",
        &[
            COMPAT_AUTH[0],
            ("Origin", "https://unknown.example"),
            ("Sec-Fetch-Site", "cross-site"),
        ],
        json!({"action":"rem","hash":hash}).to_string().as_bytes(),
    )
    .await;
    assert_eq!(untrusted.status, 403);
    assert!(engine.entry(&t.info_hash()).is_some());

    let settings = resp_value(&compat_json(addr, "settings", json!({"action": "get"})).await);
    assert!(settings["CacheSize"].as_u64().unwrap() > 0);
    let added = resp_value(
        &compat_json(
            addr,
            "torrents",
            json!({
                "action":"add", "link":format!("magnet:?xt=urn:btih:{hash}"),
                "title":"[LAMPA] Synthetic", "category":"tv", "save_to_db":"true",
                "data":json!({"lampa":true,"movie":{"id":123,"title":"Synthetic","private":"ignore"},"TorrServer":{"Files":[{"id":99,"path":"forged","length":9}]}}).to_string()
            }),
        )
        .await,
    );
    assert_eq!(added["hash"], hash);
    let list = resp_value(&compat_json(addr, "torrents", json!({"action":"list"})).await);
    assert!(
        list.as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["hash"] == hash)
    );
    let entry =
        resp_value(&compat_json(addr, "torrents", json!({"action":"get","hash":hash})).await);
    let listed = list
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["hash"] == hash)
        .unwrap();
    for row in [&added, listed, &entry] {
        let data: serde_json::Value = serde_json::from_str(row["data"].as_str().unwrap()).unwrap();
        assert_eq!(data["movie"]["id"], 123);
        assert!(data["movie"].get("private").is_none());
        let file_ids: Vec<_> = data["TorrServer"]["Files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["id"].as_u64().unwrap())
            .collect();
        assert_eq!(
            file_ids,
            [1, 2],
            "metadata must never supply engine file IDs"
        );
    }
    let files = entry["file_stats"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    assert_eq!(files[0]["id"], 1);
    assert_eq!(files[1]["id"], 2);
    assert_eq!(files[1]["length"], 1024 * 1024);

    let path = format!("/torrserver/stream/f1.bin?link={hash}&index=2&play");
    let head = request(addr, "HEAD", &path, COMPAT_AUTH).await;
    assert_eq!(head.status, 200);
    assert_eq!(head.header("content-length"), Some("1048576"));
    assert!(head.body.is_empty());
    assert_eq!(request(addr, "GET", &path, &[]).await.status, 401);
    let part = request(
        addr,
        "GET",
        &path,
        &[COMPAT_AUTH[0], ("Range", "bytes=17-4112")],
    )
    .await;
    assert_eq!(part.status, 206);
    assert_eq!(part.header("content-range"), Some("bytes 17-4112/1048576"));
    let offset = fx.file_offset(1) as usize;
    assert_eq!(part.body, fx.data[offset + 17..offset + 4113]);
    assert!(!part.truncated);
    let entire = request(addr, "GET", &path, COMPAT_AUTH).await;
    assert_eq!(entire.status, 200);
    assert_eq!(entire.body, fx.data[offset..]);
    assert!(!entire.truncated);
    let outside = request(
        addr,
        "GET",
        &path,
        &[COMPAT_AUTH[0], ("Range", "bytes=1048576-")],
    )
    .await;
    assert_eq!(outside.status, 416);
    assert_eq!(outside.header("content-range"), Some("bytes */1048576"));
    assert_eq!(
        request(
            addr,
            "GET",
            &path.replace("index=2", "index=0"),
            COMPAT_AUTH
        )
        .await
        .status,
        400
    );
    assert_eq!(
        request(
            addr,
            "GET",
            &path.replace("index=2", "index=3"),
            COMPAT_AUTH
        )
        .await
        .status,
        404
    );

    // File-scoped signed playback: a fresh external player without credentials
    // can use the returned URL, but it does not gain access to management.
    let playback = files[1]["playback_url"]
        .as_str()
        .expect("signed playback URL");
    assert!(playback.starts_with("/stream/"));
    let signed = request(addr, "GET", playback, &[("Range", "bytes=17-4112")]).await;
    assert_eq!(signed.status, 206);
    assert_eq!(signed.body, part.body);
    let ordinary = request(
        addr,
        "GET",
        &path.replace("index=2", "index=1"),
        COMPAT_AUTH,
    )
    .await;
    assert_eq!(ordinary.body, fx.data[..offset]);

    let set = compat_json(
        addr,
        "viewed",
        json!({
            "action":"set", "hash":hash, "file_index":2, "timecode":12.5
        }),
    )
    .await;
    assert!(
        (200..300).contains(&set.status),
        "{}",
        String::from_utf8_lossy(&set.body)
    );
    let viewed =
        resp_value(&compat_json(addr, "viewed", json!({"action":"list","hash":hash})).await);
    assert!(
        viewed
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["file_index"] == 2 && entry["timecode"].as_f64() == Some(12.5))
    );
    let rem_viewed = compat_json(
        addr,
        "viewed",
        json!({"action":"rem","hash":hash,"file_index":2}),
    )
    .await;
    assert!((200..300).contains(&rem_viewed.status));
    let viewed =
        resp_value(&compat_json(addr, "viewed", json!({"action":"list","hash":hash})).await);
    assert!(
        !viewed
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["file_index"] == 2)
    );
    assert!(engine.entry(&t.info_hash()).is_some());

    let cache = resp_value(&compat_json(addr, "cache", json!({"action":"get","hash":hash})).await);
    assert_eq!(cache["Hash"], hash);
    assert!(cache["Readers"].is_array());
    assert!(cache["Pieces"].is_object());

    let download = request(addr, "HEAD", "/torrserver/download/1", COMPAT_AUTH).await;
    assert_eq!(download.status, 200);
    assert_eq!(download.header("content-length"), Some("1048576"));
    let download = request(addr, "GET", "/torrserver/download/1", COMPAT_AUTH).await;
    assert_eq!(download.status, 200);
    assert_eq!(download.body.len(), 1 << 20);
    assert!(!download.truncated);
    assert_eq!(
        compat_json(addr, "torrents", json!({"action":"unknown"}))
            .await
            .status,
        400
    );
    assert_eq!(
        compat_json(addr, "torrents", json!({"action":"get","hash":"bad"}))
            .await
            .status,
        400
    );
    assert!(
        (200..300).contains(
            &compat_json(addr, "torrents", json!({"action":"drop","hash":hash}))
                .await
                .status
        )
    );
    assert!(
        engine.entry(&t.info_hash()).is_some(),
        "drop must not delete"
    );
    assert!(
        (200..300).contains(
            &compat_json(addr, "torrents", json!({"action":"rem","hash":hash}))
                .await
                .status
        )
    );
    assert!(engine.entry(&t.info_hash()).is_none());
    engine.shutdown().await;
}

#[tokio::test]
async fn torrserver_preload_does_not_fake_completion_for_a_stalled_swarm() {
    let fx = Fixture::new(64 * 1024, &[8 << 20], 193);
    let (peer, _hit) = stalling_seeder(&fx).await;
    let engine = Engine::start(EngineConfig {
        dht: false,
        listen: None,
        cache_bytes: 32 << 20,
        ..EngineConfig::default()
    })
    .await;
    let torrent = engine
        .add(
            fx.meta(),
            AddOptions {
                peers: vec![peer],
                ..AddOptions::default()
            },
        )
        .unwrap();
    let addr = compat_listener(&engine).await;
    let hash = torrent.info_hash().as_string();
    let stream = format!("/torrserver/stream/fixture?link={hash}&index=1");
    // Native callers and TorrServer callers independently own warm sessions.
    let native_route = format!("/api/v1/torrents/{hash}/files/0/prebuffer");
    let native_auth = [("Authorization", "Bearer native")];
    let native = resp_value(
        &request_with_body(
            addr,
            "POST",
            &native_route,
            &[native_auth[0], ("Content-Type", "application/json")],
            b"{}",
        )
        .await,
    );
    let native_session = native["session_id"].as_u64().unwrap();
    let start = request(addr, "GET", &format!("{stream}&preload"), COMPAT_AUTH).await;
    let start = resp_value(&start);
    assert!(start["preload_size"].as_u64().unwrap() > 0);
    for mode in ["preload", "stat", "stat"] {
        let reply =
            resp_value(&request(addr, "GET", &format!("{stream}&{mode}"), COMPAT_AUTH).await);
        assert!(
            reply["preloaded_bytes"].as_u64().unwrap() < reply["preload_size"].as_u64().unwrap(),
            "{reply}"
        );
        assert!(reply["percent"].as_u64().unwrap() < 100, "{reply}");
    }
    let dropped = compat_json(
        addr,
        "torrents",
        serde_json::json!({"action":"drop","hash":hash}),
    )
    .await;
    assert_eq!(dropped.status, 202, "native prebuffer remains active");
    let retained = resp_value(&request(addr, "GET", &native_route, &native_auth).await);
    assert_eq!(retained["session_id"], native_session);
    assert_eq!(retained["shared"], true);
    assert_eq!(
        request(addr, "GET", &format!("{stream}&stat"), COMPAT_AUTH)
            .await
            .status,
        404
    );
    engine.shutdown().await;
}

/// Optional local benchmark: compare native and compat for the same warmed
/// synthetic torrent under identical conditions. This is not a WAN benchmark.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "manual warm-reader loopback benchmark"]
async fn torrserver_reader_loopback_benchmark() {
    let fx = Fixture::new(256 * 1024, &[8 << 20], 194);
    let engine = Engine::start(EngineConfig {
        dht: false,
        listen: None,
        cache_bytes: 32 << 20,
        ..EngineConfig::default()
    })
    .await;
    let torrent = engine
        .add(
            fx.meta(),
            AddOptions {
                peers: vec![seeder(&fx, Faults::default()).await],
                ..AddOptions::default()
            },
        )
        .unwrap();
    let addr = compat_listener(&engine).await;
    let hash = torrent.info_hash().as_string();
    let routes = [
        (
            format!("/stream/{hash}/0/fixture"),
            [("Authorization", "Bearer native")],
        ),
        (
            format!("/torrserver/stream/fixture?link={hash}&index=1&play"),
            [COMPAT_AUTH[0]],
        ),
    ];
    let warm = request(addr, "GET", &routes[0].0, &routes[0].1).await;
    assert_eq!(warm.body, *fx.data);
    let mut measurements: [Vec<f64>; 2] = Default::default();
    for trial in 0..8 {
        for j in [trial % 2, 1 - trial % 2] {
            let start = std::time::Instant::now();
            let reply = request(addr, "GET", &routes[j].0, &routes[j].1).await;
            let elapsed = start.elapsed().as_secs_f64();
            assert_eq!(reply.status, 200);
            assert!(!reply.truncated);
            assert_eq!(reply.body, *fx.data);
            measurements[j].push((reply.body.len() as f64) / (1024.0 * 1024.0) / elapsed);
        }
    }
    for (name, trials) in ["native", "compat"].into_iter().zip(&mut measurements) {
        trials.sort_by(f64::total_cmp);
        let median = (trials[3] + trials[4]) / 2.0;
        println!("{name}: median {median:.1} MiB/s (8 trials), {trials:?}");
    }
    engine.shutdown().await;
}

#[tokio::test]
async fn torrserver_padding_does_not_shift_file_ids_or_become_playable() {
    // Fixture metadata for a three-file pack; turn the middle file into an
    // explicit BEP 47 padding file without changing the piece data.
    let mut fx = Fixture::named(
        64 * 1024,
        &[
            ("first.bin".into(), 64 * 1024),
            ("padding".into(), 4096),
            ("second.bin".into(), 64 * 1024),
        ],
        195,
    );
    let needle = b"d6:lengthi4096e4:pathl7:paddingee";
    let at = fx
        .meta_info
        .windows(needle.len())
        .position(|bytes| bytes == needle)
        .unwrap();
    fx.meta_info
        .splice(at..at + 1, b"d4:attr1:p".iter().copied());
    fx.info_hash = seedpipe_wire::Id20::new(support::sha1(&fx.meta_info));
    let meta = fx.meta();
    assert!(meta.files[1].padding);
    let engine = Engine::start(EngineConfig {
        dht: false,
        listen: None,
        ..EngineConfig::default()
    })
    .await;
    let torrent = engine.add(meta, AddOptions::default()).unwrap();
    let addr = compat_listener(&engine).await;
    let hash = torrent.info_hash().as_string();
    let record = resp_value(
        &compat_json(
            addr,
            "torrents",
            serde_json::json!({"action":"get","hash":hash}),
        )
        .await,
    );
    let ids: Vec<u64> = record["file_stats"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["id"].as_u64().unwrap())
        .collect();
    assert_eq!(ids, [1, 3]);
    let file_stats = record["file_stats"].as_array().unwrap();
    let signed = file_stats[1]["play_url"]
        .as_str()
        .expect("signed non-padding file");
    assert!(signed.starts_with(&format!("play/{hash}/3?playback=")));
    let signed = format!("/torrserver/{signed}");
    assert_eq!(request(addr, "HEAD", &signed, &[]).await.status, 200);
    assert_eq!(
        request(
            addr,
            "HEAD",
            &signed.replace(&format!("/{hash}/3?"), &format!("/{hash}/2?")),
            &[]
        )
        .await
        .status,
        401
    );
    let hidden = request(
        addr,
        "HEAD",
        &format!("/torrserver/stream/padding?link={hash}&index=2&play"),
        COMPAT_AUTH,
    )
    .await;
    assert_eq!(hidden.status, 404);
    let last = request(
        addr,
        "HEAD",
        &format!("/torrserver/stream/second.bin?link={hash}&index=3&play"),
        COMPAT_AUTH,
    )
    .await;
    assert_eq!(last.status, 200);
    assert_eq!(last.header("content-length"), Some("65536"));
    engine.shutdown().await;
}

#[tokio::test]
async fn torrserver_drop_defers_unload_while_two_independent_readers_need_data() {
    use seedpipe_engine::MemStore;
    use std::sync::Arc;
    let fx = Fixture::new(64 * 1024, &[512 * 1024], 196);
    let engine = Engine::start_with_store(
        EngineConfig {
            dht: false,
            listen: None,
            cache_bytes: 32 << 20,
            ..EngineConfig::default()
        },
        Arc::new(MemStore::default()),
    )
    .await;
    let t = engine
        .add_link(
            &seedpipe_engine::Link::Torrent(
                [&b"d4:info"[..], fx.meta_info.as_slice(), &b"e"[..]].concat(),
            ),
            AddOptions {
                peers: vec![seeder(&fx, Faults::default()).await],
                ..AddOptions::default()
            },
        )
        .await
        .unwrap();
    let addr = compat_listener(&engine).await;
    let hash = t.info_hash().as_string();
    let mut a = t
        .open_range(seedpipe_types::FileIdx(0), 0, 128 * 1024)
        .unwrap();
    let mut b = t
        .open_range(seedpipe_types::FileIdx(0), 128 * 1024, 256 * 1024)
        .unwrap();
    let busy = compat_json(
        addr,
        "torrents",
        serde_json::json!({"action":"drop","hash":hash}),
    )
    .await;
    assert_eq!(busy.status, 202, "{}", String::from_utf8_lossy(&busy.body));
    assert!(engine.entry(&t.info_hash()).unwrap().is_loaded());

    async fn drain(reader: &mut seedpipe_engine::FileReader) -> Vec<u8> {
        use futures::StreamExt;
        let mut bytes = Vec::new();
        while let Some(frame) = tokio::time::timeout(READ_TIMEOUT, reader.next())
            .await
            .unwrap()
        {
            bytes.extend_from_slice(&frame.unwrap());
        }
        bytes
    }
    let (a_bytes, b_bytes) = tokio::join!(drain(&mut a), drain(&mut b));
    assert_eq!(a_bytes, fx.data[..128 * 1024]);
    assert_eq!(b_bytes, fx.data[128 * 1024..256 * 1024]);
    drop((a, b));
    // Give the actor and durable record save a chance to observe the closure.
    tokio::time::timeout(Duration::from_secs(8), async {
        while engine.persisted(&t.info_hash()) != Some(true)
            || !t.stream_statuses().is_empty()
            || !t.counters().asleep.load(Ordering::Acquire)
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let released = compat_json(
        addr,
        "torrents",
        serde_json::json!({"action":"drop","hash":hash}),
    )
    .await;
    assert_eq!(
        released.status,
        200,
        "{}",
        String::from_utf8_lossy(&released.body)
    );
    assert!(!engine.entry(&t.info_hash()).unwrap().is_loaded());
    let stream = format!("/torrserver/stream/fixture?link={hash}&index=1&play");
    let head = request(addr, "HEAD", &stream, COMPAT_AUTH).await;
    assert_eq!(head.status, 200);
    assert!(
        !engine.entry(&t.info_hash()).unwrap().is_loaded(),
        "HEAD must not load a dormant entry"
    );
    let added = compat_json(addr,"torrents",serde_json::json!({"action":"add","link":format!("magnet:?xt=urn:btih:{hash}"),"save_to_db":true})).await;
    assert_eq!(resp_value(&added)["hash"], hash);
    assert!(engine.entry(&t.info_hash()).unwrap().is_loaded());
    engine.shutdown().await;
}

#[tokio::test]
async fn torrserver_opt_in_external_player_key_grants_only_the_preloaded_file() {
    const KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let fx = Fixture::new(64 * 1024, &[512 * 1024, 128 * 1024], 197);
    let engine = Engine::start(EngineConfig {
        dht: false,
        listen: None,
        cache_bytes: 32 << 20,
        ..EngineConfig::default()
    })
    .await;
    let t = engine
        .add(
            fx.meta(),
            AddOptions {
                peers: vec![seeder(&fx, Faults::default()).await],
                ..AddOptions::default()
            },
        )
        .unwrap();
    let addr = compat_listener_with_key(&engine, Some(KEY)).await;
    let hash = t.info_hash().as_string();
    let stream = format!("/torrserver/p/{KEY}/stream/f0.bin?link={hash}&index=1");
    assert!(
        (400..500).contains(
            &request(addr, "GET", &format!("{stream}&play"), &[])
                .await
                .status
        )
    );
    let wrong = [("Authorization", "Basic bGFtcGE6d3Jvbmc=")];
    assert_eq!(
        request(addr, "GET", &format!("{stream}&preload"), &wrong)
            .await
            .status,
        401
    );
    assert!(
        (400..500).contains(
            &request(addr, "GET", &format!("{stream}&play"), &[])
                .await
                .status
        )
    );
    let download = request(
        addr,
        "HEAD",
        &format!("/torrserver/p/{KEY}/download/1"),
        COMPAT_AUTH,
    )
    .await;
    assert_eq!(download.status, 200);
    assert_eq!(download.header("content-length"), Some("1048576"));
    let preload =
        resp_value(&request(addr, "GET", &format!("{stream}&preload"), COMPAT_AUTH).await);
    assert!(preload["preload_size"].as_u64().unwrap() > 0);
    let player = request(
        addr,
        "GET",
        &format!("{stream}&play"),
        &[("Range", "bytes=0-4095")],
    )
    .await;
    assert_eq!(
        player.status,
        206,
        "{}",
        String::from_utf8_lossy(&player.body)
    );
    assert_eq!(player.body, fx.data[..4096]);
    assert_eq!(
        request(addr, "HEAD", &format!("{stream}&play"), &[])
            .await
            .status,
        200
    );
    for unavailable in [
        format!("{stream}&stat"),
        format!("{stream}&preload"),
        format!("{stream}&play").replace("index=1", "index=2"),
        format!("/torrserver/p/{KEY}/torrents"),
        format!("{stream}&play").replace(KEY, &"a".repeat(64)),
        format!("/torrserver/stream/f0.bin?link={hash}&index=1&play"),
    ] {
        assert!(
            (400..500).contains(&request(addr, "GET", &unavailable, &[]).await.status),
            "{unavailable}"
        );
    }
    engine.shutdown().await;
}

// A normal Basic-authenticated Lampa address returns a relative, scoped media
// URL. A headerless player can open it without the optional private namespace
// and without having first warmed any engine reader.
#[tokio::test]
async fn torrserver_basic_returns_scoped_play_link_without_preload() {
    use serde_json::json;
    let fx = Fixture::new(64 * 1024, &[512 * 1024, 1024 * 1024], 198);
    let another = Fixture::new(64 * 1024, &[512 * 1024, 1024 * 1024], 199);
    let engine = Engine::start(EngineConfig {
        dht: false,
        listen: None,
        cache_bytes: 32 << 20,
        ..EngineConfig::default()
    })
    .await;
    let t = engine
        .add(
            fx.meta(),
            AddOptions {
                peers: vec![seeder(&fx, Faults::default()).await],
                ..AddOptions::default()
            },
        )
        .unwrap();
    let other = engine.add(another.meta(), AddOptions::default()).unwrap();
    let addr = compat_listener(&engine).await;
    let hash = t.info_hash().as_string();
    let other_hash = other.info_hash().as_string();
    let path = format!("/torrserver/play/{hash}/2");

    let added = resp_value(
        &compat_json(
            addr,
            "torrents",
            json!({
                "action":"add", "link":format!("magnet:?xt=urn:btih:{hash}"), "save_to_db":true
            }),
        )
        .await,
    );
    let fetched =
        resp_value(&compat_json(addr, "torrents", json!({"action":"get","hash":hash})).await);
    let first = &added["file_stats"][1];
    let row = &fetched["file_stats"][1];
    assert_eq!(first["id"], 2);
    assert_eq!(row["id"], 2);
    let added_link = first["play_url"]
        .as_str()
        .expect("signed compatibility play_url on add");
    let fetched_link = row["play_url"]
        .as_str()
        .expect("signed compatibility play_url on get");
    let prefix = format!("play/{hash}/2?playback=");
    assert!(added_link.starts_with(&prefix));
    assert!(fetched_link.starts_with(&prefix));
    // Resolve as a real client would, retaining the non-root mounting path.
    let base = url::Url::parse(&format!("http://{addr}/torrserver/")).unwrap();
    let resolved = base.join(fetched_link).unwrap();
    assert_eq!(resolved.path(), path);
    let query = resolved.query().unwrap();
    assert!(query.starts_with("playback="));
    let signed = format!("{}?{query}", resolved.path());
    let add_resolved = base.join(added_link).unwrap();
    let add_signed = format!("{}?{}", add_resolved.path(), add_resolved.query().unwrap());

    // A genuine cold engine: no reader has ever opened or requested prebuffer.
    assert!(t.stream_statuses().is_empty());
    let head = request(addr, "HEAD", &signed, &[]).await;
    assert_eq!(head.status, 200);
    assert_eq!(head.header("content-length"), Some("1048576"));
    assert!(head.body.is_empty());
    assert!(t.stream_statuses().is_empty());
    let part = request(addr, "GET", &signed, &[("Range", "bytes=17-4112")]).await;
    assert_eq!(part.status, 206);
    assert_eq!(part.header("content-range"), Some("bytes 17-4112/1048576"));
    let offset = fx.file_offset(1) as usize;
    assert_eq!(part.body, fx.data[offset + 17..offset + 4113]);
    assert!(!part.truncated);
    let entire = request(addr, "GET", &add_signed, &[]).await;
    assert_eq!(entire.status, 200);
    assert_eq!(
        support::sha1(&entire.body),
        support::sha1(&fx.data[offset..])
    );
    assert_eq!(entire.body, fx.data[offset..]);
    let invalid_range = request(addr, "GET", &signed, &[("Range", "bytes=1048576-")]).await;
    assert_eq!(invalid_range.status, 416);
    assert_eq!(
        invalid_range.header("content-range"),
        Some("bytes */1048576")
    );

    // Ordinary Basic without a URL token is still supported; a bare media
    // path/hash is not a credential, and invalid Basic cannot be rescued by
    // a token in the URL.
    let wrong = [("Authorization", "Basic bGFtcGE6d3Jvbmc=")];
    let native = [("Authorization", "Bearer native")];
    let basic = request(
        addr,
        "GET",
        &path,
        &[COMPAT_AUTH[0], ("Range", "bytes=17-4112")],
    )
    .await;
    assert_eq!(basic.status, 206);
    assert_eq!(basic.body, part.body);
    for (url, headers) in [
        (&path[..], &[][..]),
        (&path[..], &wrong[..]),
        (&signed[..], &wrong[..]),
        (&signed[..], &native[..]),
    ] {
        let reply = request(addr, "HEAD", url, headers).await;
        assert_eq!(reply.status, 401, "unexpected auth acceptance: {url}");
    }
    assert_eq!(
        request(
            addr,
            "HEAD",
            &format!("/torrserver/play/{hash}/0"),
            COMPAT_AUTH
        )
        .await
        .status,
        400
    );
    assert_eq!(
        request(
            addr,
            "HEAD",
            &format!("/torrserver/play/{hash}/3"),
            COMPAT_AUTH
        )
        .await
        .status,
        404
    );
    assert_eq!(
        request(addr, "HEAD", "/torrserver/play/invalid/1", COMPAT_AUTH)
            .await
            .status,
        400
    );

    let mut tampered = query.to_string();
    let last = tampered.pop().unwrap();
    tampered.push(if last == 'a' { 'b' } else { 'a' });
    // Exact hash, file and route scope; alternate index spells are rejected,
    // a second real registered torrent cannot borrow the first one's grant,
    // and no management/prebuffer endpoints accept it.
    for bad in [
        format!("/torrserver/play/{hash}/1?{query}"),
        format!("/torrserver/play/{hash}/3?{query}"),
        format!("/torrserver/play/{hash}/02?{query}"),
        format!("/torrserver/play/{other_hash}/2?{query}"),
        format!("{path}?{tampered}"),
        format!("{path}?{query}&{query}"),
        format!("{path}?{query}&play"),
        format!("/torrserver/torrents?{query}"),
        format!("/torrserver/settings?{query}"),
        format!("/torrserver/echo?{query}"),
        format!("/torrserver/stream/f1.bin?link={hash}&index=2&preload&{query}"),
        format!("/torrserver/stream/f1.bin?link={hash}&index=2&play&{query}"),
        format!("/stream/{hash}/1?{query}"),
        format!("/api/v1/torrents?{query}"),
    ] {
        let rejected = request(addr, "GET", &bad, &[]).await;
        assert_eq!(
            rejected.status, 401,
            "unexpected credential scope for {bad}"
        );
    }
    let post = request_with_body(
        addr,
        "POST",
        &format!("/torrserver/torrents?{query}"),
        &[],
        json!({"action":"rem","hash":hash}).to_string().as_bytes(),
    )
    .await;
    assert_eq!(post.status, 401);
    assert!(engine.entry(&t.info_hash()).is_some());

    // Conversely, a native API media credential cannot authorize the
    // compatibility route; the original signed native link remains usable.
    let native_link = row["playback_url"].as_str().unwrap();
    let native_query = native_link.split_once('?').unwrap().1;
    assert_eq!(
        request(addr, "HEAD", &format!("{path}?{native_query}"), &[])
            .await
            .status,
        401
    );
    assert_eq!(request(addr, "HEAD", native_link, &[]).await.status, 200);
    let untrusted = request(
        addr,
        "GET",
        &signed,
        &[
            ("Origin", "https://unknown.example"),
            ("Sec-Fetch-Site", "cross-site"),
            ("Range", "bytes=0-5"),
        ],
    )
    .await;
    assert_eq!(untrusted.status, 403);
    engine.shutdown().await;
}
