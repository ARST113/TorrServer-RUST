//! The API for client developers: metadata-only HEAD, add jobs, list paging,
//! events, CORS and one-call playback, against the real engine.
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "../../engine/tests/support/mod.rs"]
mod support;

use std::{net::SocketAddr, sync::Arc, time::Duration};

use seedpipe_engine::{Engine, EngineConfig, MemStore, MetaStore, TorrentRecord};
use support::Fixture;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

struct Resp {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Resp {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

/// One request on a fresh connection; reads the head, then the body up to
/// Content-Length (none for HEAD).
async fn request(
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
        let n = tokio::time::timeout(Duration::from_secs(20), s.read(&mut chunk))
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
    let status = lines.next().unwrap().split(' ').nth(1).unwrap();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(": "))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let mut body = buf[head_end..].to_vec();
    let want = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .map(|(_, v)| v.parse::<usize>().unwrap());
    if method != "HEAD" {
        while want.is_none_or(|w| body.len() < w) {
            let n = tokio::time::timeout(Duration::from_secs(20), s.read(&mut chunk))
                .await
                .expect("body timed out")
                .unwrap_or(0);
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n]);
        }
    }
    Resp {
        status: status.parse().unwrap(),
        headers,
        body,
    }
}

async fn get(addr: SocketAddr, path: &str) -> Resp {
    request(addr, "GET", path, &[], &[]).await
}

fn config() -> EngineConfig {
    EngineConfig {
        listen: None,
        dht: false,
        upnp: false,
        ..EngineConfig::default()
    }
}

/// An engine with `fixtures` stored (restored, not loaded).
async fn stored_engine(fixtures: &[&Fixture]) -> Engine {
    let store = Arc::new(MemStore::default());
    for (at, fx) in fixtures.iter().enumerate() {
        let record = TorrentRecord::from_meta(&fx.meta(), at as u64 + 1);
        store.save_meta(&record, &fx.meta_info).unwrap();
    }
    let engine = Engine::start_with_store(config(), store).await;
    assert_eq!(engine.restore().await.unwrap(), fixtures.len());
    engine
}

async fn serve(router: axum::Router) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = seedpipe_httpd::serve_router(router, listener, std::future::pending()).await;
    });
    addr
}

/// HEAD is answered from a stored torrent's file list: the torrent stays
/// unloaded, and Range and If-Range work as for GET.
#[tokio::test]
async fn head_answers_a_stored_torrent_without_loading_it() {
    let fx = Fixture::new(64 * 1024, &[1000 << 10, 4096], 95);
    let engine = stored_engine(&[&fx]).await;
    let addr = serve(seedpipe_httpd::router(engine.clone())).await;
    let hash = fx.info_hash.as_string();
    let path = format!("/stream/{hash}/0/f0.bin");
    let head = |extra: &'static [(&'static str, &'static str)]| {
        let path = path.clone();
        async move { request(addr, "HEAD", &path, extra, &[]).await }
    };
    let whole = head(&[]).await;
    assert_eq!(whole.status, 200);
    assert_eq!(whole.header("content-length"), Some("1024000"));
    let etag = whole.header("etag").unwrap().to_owned();
    let part = head(&[("Range", "BYTES=10-19")]).await;
    assert_eq!(part.status, 206);
    assert_eq!(part.header("content-range"), Some("bytes 10-19/1024000"));
    let stale = head(&[("Range", "bytes=10-19"), ("If-Range", "\"other\"")]).await;
    assert_eq!(stale.status, 200);
    let fresh = request(
        addr,
        "HEAD",
        &path,
        &[("Range", "bytes=10-19"), ("If-Range", &etag)],
        &[],
    )
    .await;
    assert_eq!(fresh.status, 206);
    assert_eq!(head(&[("Range", "bytes=2000000-")]).await.status, 416);
    let missing = request(addr, "HEAD", &format!("/stream/{hash}/7"), &[], &[]).await;
    assert_eq!(missing.status, 404);
    assert!(
        !engine.entry(&fx.info_hash).unwrap().is_loaded(),
        "HEAD loaded the stored torrent"
    );
    // The link shortcut answers HEAD with the same redirect as GET.
    let shortcut = request(addr, "HEAD", &format!("/stream?link={hash}"), &[], &[]).await;
    assert_eq!(shortcut.status, 302);
    let location = shortcut.header("location").unwrap();
    assert!(location.starts_with(&format!("/stream/{hash}/0/")));
    engine.shutdown().await;
}

/// The bundled spec is served in every build.
#[tokio::test]
async fn the_api_serves_its_openapi_description() {
    let engine = Engine::start(config()).await;
    let addr = serve(seedpipe_httpd::router(engine.clone())).await;
    let spec = get(addr, "/api/v1/openapi.yaml").await;
    assert_eq!(spec.status, 200);
    assert!(
        spec.header("content-type")
            .unwrap()
            .starts_with("application/yaml")
    );
    assert!(
        String::from_utf8(spec.body)
            .unwrap()
            .starts_with("openapi: 3.1")
    );
    engine.shutdown().await;
}

/// A peer that accepts connections and never answers: a magnet add dialing it
/// waits for metadata until its timeout.
async fn silent_peer() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            held.push(socket);
        }
    });
    addr
}

/// A slow magnet add is listed with its progress, and DELETE on the torrent
/// cancels it: the waiting caller gets `Cancelled` and the job is gone. A
/// failed add is listed with its reason until it is dismissed.
#[tokio::test]
async fn magnet_adds_are_listed_and_cancelled() {
    use seedpipe_engine::{AddOptions, EngineError, Link, TorrentDetails};
    let engine = Engine::start(config()).await;
    let addr = serve(seedpipe_httpd::router(engine.clone())).await;
    let hash = "1234567890abcdef1234567890abcdef12345678";
    let link = Link::parse(&format!("magnet:?xt=urn:btih:{hash}")).unwrap();
    let opts = AddOptions {
        peers: vec![silent_peer().await],
        ..AddOptions::default()
    };
    let adding = {
        let (engine, link) = (engine.clone(), link.clone());
        tokio::spawn(async move {
            engine
                .add_link_with_details(&link, opts, TorrentDetails::default())
                .await
        })
    };
    let jobs = loop {
        let jobs = get(addr, "/api/v1/adds").await.json();
        if jobs[0]["peers_connected"].as_u64() > Some(0) {
            break jobs;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(jobs[0]["info_hash"], hash);
    assert_eq!(jobs[0]["state"], "resolving");
    assert!(jobs[0]["peers_found"].as_u64() > Some(0), "{jobs}");
    assert!(jobs[0].get("error").is_none());
    assert!(jobs[0].get("last_error").is_none(), "{jobs}");
    assert_eq!(get(addr, &format!("/api/v1/adds/{hash}")).await.status, 200);
    let torrent = format!("/api/v1/torrents/{hash}");
    assert_eq!(
        request(addr, "DELETE", &torrent, &[], &[]).await.status,
        204
    );
    let result = tokio::time::timeout(Duration::from_secs(5), adding)
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(result, Err(EngineError::Cancelled)),
        "{:?}",
        result.err()
    );
    assert_eq!(
        get(addr, "/api/v1/adds").await.json(),
        serde_json::json!([])
    );
    assert_eq!(get(addr, &format!("/api/v1/adds/{hash}")).await.status, 404);
    assert_eq!(
        request(addr, "DELETE", &torrent, &[], &[]).await.status,
        404
    );

    // Without DHT, trackers or peers the add fails at once; its reason stays.
    let added = request(
        addr,
        "POST",
        "/api/v1/torrents",
        &[("Content-Type", "application/json")],
        format!(r#"{{"link":"{hash}"}}"#).as_bytes(),
    )
    .await;
    assert_eq!(added.status, 502);
    let job = get(addr, &format!("/api/v1/adds/{hash}")).await.json();
    assert_eq!(job["state"], "failed");
    assert!(job["error"].as_str().unwrap().contains("metadata"), "{job}");
    let path = format!("/api/v1/adds/{hash}");
    assert_eq!(request(addr, "DELETE", &path, &[], &[]).await.status, 204);
    assert_eq!(request(addr, "DELETE", &path, &[], &[]).await.status, 404);

    // A peer that refuses the connection is the add's last error.
    let refusing = {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap()
    };
    let opts = AddOptions {
        peers: vec![refusing],
        ..AddOptions::default()
    };
    let result = engine
        .add_link_with_details(&link, opts, TorrentDetails::default())
        .await;
    assert!(result.is_err());
    let job = get(addr, &path).await.json();
    assert_eq!(job["state"], "failed");
    assert_eq!(job["peers_connected"], 0);
    let last = job["last_error"].as_str().unwrap_or_default();
    assert!(last.starts_with(&refusing.to_string()), "{job}");
    engine.shutdown().await;
}

/// The list sorts by name, added time or size, pages with a cursor that
/// survives removals between pages, and reports the new fields.
#[tokio::test]
async fn the_torrent_list_sorts_and_pages_with_a_stable_cursor() {
    let fixtures: Vec<Fixture> = [3u64, 1, 4, 2]
        .iter()
        .map(|&kib| Fixture::new(16 * 1024, &[kib << 10, 512], kib))
        .collect();
    let store = Arc::new(MemStore::default());
    for (fx, (title, added)) in fixtures.iter().zip([
        ("Episode 10", 40),
        ("episode 9", 10),
        ("Alpha", 30),
        ("Zulu", 20),
    ]) {
        let mut record = TorrentRecord::from_meta(&fx.meta(), added);
        record.details.title = Some(title.into());
        store.save_meta(&record, &fx.meta_info).unwrap();
    }
    let engine = Engine::start_with_store(config(), store).await;
    assert_eq!(engine.restore().await.unwrap(), 4);
    let addr = serve(seedpipe_httpd::router(engine.clone())).await;
    let titles = |resp: &Resp| -> Vec<String> {
        resp.json()
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["title"].as_str().unwrap().to_owned())
            .collect()
    };
    let by_name = get(addr, "/api/v1/torrents?sort=name").await;
    assert_eq!(
        titles(&by_name),
        ["Alpha", "episode 9", "Episode 10", "Zulu"]
    );
    assert_eq!(by_name.header("x-total-count"), Some("4"));
    assert_eq!(by_name.header("x-next-cursor"), None);
    let first = &by_name.json()[0];
    assert_eq!(first["added_at"], 30);
    assert_eq!(first["file_count"], 2);
    assert_eq!(first["download_bytes_per_sec"], 0);
    assert_eq!(first["upload_bytes_per_sec"], 0);

    let page = get(addr, "/api/v1/torrents?sort=added&order=desc&limit=2").await;
    assert_eq!(titles(&page), ["Episode 10", "Alpha"]);
    let cursor = page.header("x-next-cursor").unwrap().to_owned();
    // Removing a listed torrent between pages skips nothing.
    engine.remove(&fixtures[2].info_hash).await.unwrap();
    let next = format!("/api/v1/torrents?sort=added&order=desc&limit=2&cursor={cursor}");
    let rest = get(addr, &next).await;
    assert_eq!(titles(&rest), ["Zulu", "episode 9"]);
    assert_eq!(rest.header("x-next-cursor"), None);
    assert_eq!(rest.header("x-total-count"), Some("3"));

    let small = get(addr, "/api/v1/torrents?sort=size&limit=1").await;
    assert_eq!(titles(&small), ["episode 9"]);
    for bad in [
        "sort=rating",
        "order=up",
        "limit=0",
        "limit=501",
        "limit=x",
        "sort=size&cursor=nope",
    ] {
        let resp = get(addr, &format!("/api/v1/torrents?{bad}")).await;
        assert_eq!(resp.status, 400, "{bad}");
        assert_eq!(resp.json()["type"], "urn:seedpipe:problem:invalid-page");
    }
    // A cursor for another sort is refused rather than misread.
    let other = format!("/api/v1/torrents?sort=size&limit=2&cursor={cursor}");
    assert_eq!(get(addr, &other).await.status, 400);
    let typo = get(addr, "/api/v1/torrents?category=movi").await;
    assert_eq!(typo.json()["type"], "urn:seedpipe:problem:invalid-category");
    // Search ignores case, accents and separators, and wants every word, in
    // any order. (No digits: the info hashes are searched too. Alpha is gone.)
    for (q, found) in [
        ("ZULU", &["Zulu"][..]),
        ("zu.LU", &["Zulu"]),
        ("%C3%A9pisode%20zulu", &[]),
        ("%C3%A9pisode", &["episode 9", "Episode 10"]),
        ("sode_EPI", &["episode 9", "Episode 10"]),
    ] {
        let resp = get(addr, &format!("/api/v1/torrents?sort=name&q={q}")).await;
        assert_eq!(titles(&resp), found, "{q}");
    }
    engine.shutdown().await;
}

/// Read an open response until `needle` appears.
async fn read_until(s: &mut TcpStream, seen: &mut Vec<u8>, needle: &str) {
    let mut chunk = vec![0u8; 16 * 1024];
    while !String::from_utf8_lossy(seen).contains(needle) {
        let n = tokio::time::timeout(Duration::from_secs(10), s.read(&mut chunk))
            .await
            .unwrap_or_else(|_| panic!("no {needle} in {}", String::from_utf8_lossy(seen)))
            .unwrap();
        assert!(n > 0, "stream ended before {needle}");
        seen.extend_from_slice(&chunk[..n]);
    }
}

/// The event stream reports a torrent added, a stream opened and closed, and
/// the torrent removed.
#[tokio::test]
async fn events_report_torrents_and_streams() {
    use seedpipe_engine::AddOptions;
    use seedpipe_types::FileIdx;
    let fx = Fixture::new(16 * 1024, &[64 << 10], 7);
    let engine = Engine::start(config()).await;
    let addr = serve(seedpipe_httpd::router(engine.clone())).await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    let head = format!("GET /api/v1/events HTTP/1.1\r\nHost: {addr}\r\n\r\n");
    s.write_all(head.as_bytes()).await.unwrap();
    let mut seen = Vec::new();
    read_until(&mut s, &mut seen, "event: ready").await;
    assert!(String::from_utf8_lossy(&seen).contains("text/event-stream"));
    let hash = fx.info_hash.as_string();
    let torrent = engine.add(fx.meta(), AddOptions::default()).unwrap();
    read_until(&mut s, &mut seen, &format!("\"info_hash\":\"{hash}\"")).await;
    read_until(&mut s, &mut seen, "event: torrent.added").await;
    let reader = torrent.open(FileIdx(0), 0).unwrap();
    read_until(&mut s, &mut seen, "event: stream.started").await;
    drop(reader);
    read_until(&mut s, &mut seen, "event: stream.stopped").await;
    engine.remove(&fx.info_hash).await.unwrap();
    read_until(&mut s, &mut seen, "event: torrent.removed").await;
    engine.shutdown().await;
}

/// CORS is off by default; a listed origin gets preflights answered, its
/// responses readable, and (without a token) past the cross-site guard.
#[tokio::test]
async fn cors_admits_only_listed_origins() {
    let engine = Engine::start(config()).await;
    let plain = serve(seedpipe_httpd::router(engine.clone())).await;
    let origins = seedpipe_httpd::CorsOrigins::new(["http://app.example:8080".to_owned()]);
    let addr = serve(seedpipe_httpd::with_cors(
        seedpipe_httpd::router(engine.clone()),
        origins.unwrap(),
    ))
    .await;
    let listed = ("Origin", "http://app.example:8080");
    let other = ("Origin", "http://evil.example");
    let preflight = [listed, ("Access-Control-Request-Method", "POST")];
    let off = request(plain, "OPTIONS", "/api/v1/torrents", &preflight, &[]).await;
    assert_eq!(off.header("access-control-allow-origin"), None);

    let answered = request(addr, "OPTIONS", "/api/v1/torrents", &preflight, &[]).await;
    assert_eq!(answered.status, 204);
    assert_eq!(
        answered.header("access-control-allow-origin"),
        Some("http://app.example:8080")
    );
    let allowed = answered.header("access-control-allow-headers").unwrap();
    assert!(allowed.contains("Authorization") && allowed.contains("Range"));
    assert_eq!(answered.header("access-control-allow-credentials"), None);

    let list = request(addr, "GET", "/api/v1/torrents", &[listed], &[]).await;
    assert_eq!(list.status, 200);
    assert_eq!(
        list.header("access-control-allow-origin"),
        Some("http://app.example:8080")
    );
    assert!(
        list.header("access-control-expose-headers")
            .unwrap()
            .contains("X-Next-Cursor")
    );
    let foreign = request(addr, "GET", "/api/v1/torrents", &[other], &[]).await;
    assert_eq!(foreign.header("access-control-allow-origin"), None);
    let health = request(addr, "GET", "/healthz", &[listed], &[]).await;
    assert_eq!(health.header("access-control-allow-origin"), None);

    // Without a token, a cross-site POST is refused unless its origin is listed.
    let prebuffer = "/api/v1/torrents/0123456789abcdef0123456789abcdef01234567/files/0/prebuffer";
    let json = ("Content-Type", "application/json");
    let refused = request(addr, "POST", prebuffer, &[other, json], &[]).await;
    assert_eq!(refused.status, 403);
    let passed = request(addr, "POST", prebuffer, &[listed, json], &[]).await;
    assert_eq!(passed.status, 404, "past the guard to the handler");
    engine.shutdown().await;
}

/// `*` admits every origin, `null` included, and answers Chromium's Private
/// Network Access preflight, but never relaxes the cross-site guard: on a
/// server without a token a cross-site write is still refused.
#[tokio::test]
async fn cors_for_any_origin_leaves_the_cross_site_guard_alone() {
    let engine = Engine::start(config()).await;
    let origins = seedpipe_httpd::CorsOrigins::new(["*".to_owned()]).unwrap();
    assert!(origins.admits_any());
    let addr = serve(seedpipe_httpd::with_cors(
        seedpipe_httpd::router(engine.clone()),
        origins,
    ))
    .await;
    let file_page = ("Origin", "null");
    let preflight = [
        file_page,
        ("Access-Control-Request-Method", "POST"),
        ("Access-Control-Request-Private-Network", "true"),
    ];
    let answered = request(addr, "OPTIONS", "/api/v1/play", &preflight, &[]).await;
    assert_eq!(answered.status, 204);
    assert_eq!(answered.header("access-control-allow-origin"), Some("null"));
    assert_eq!(
        answered.header("access-control-allow-private-network"),
        Some("true")
    );
    let plain = request(
        addr,
        "OPTIONS",
        "/api/v1/play",
        &[file_page, ("Access-Control-Request-Method", "POST")],
        &[],
    )
    .await;
    assert_eq!(plain.header("access-control-allow-private-network"), None);
    let list = request(
        addr,
        "GET",
        "/api/v1/torrents",
        &[("Origin", "http://lampa.example")],
        &[],
    )
    .await;
    assert_eq!(list.status, 200);
    assert_eq!(
        list.header("access-control-allow-origin"),
        Some("http://lampa.example")
    );
    let prebuffer = "/api/v1/torrents/0123456789abcdef0123456789abcdef01234567/files/0/prebuffer";
    let json = ("Content-Type", "application/json");
    let refused = request(addr, "POST", prebuffer, &[file_page, json], &[]).await;
    assert_eq!(
        refused.status, 403,
        "no token: the cross-site guard still applies"
    );
    engine.shutdown().await;
}

/// A stand-in indexer: a .torrent, a redirect to a magnet, and the ways a
/// download link fails.
async fn indexer(torrent: Vec<u8>, magnet: String) -> SocketAddr {
    use axum::{
        http::{StatusCode, header},
        response::IntoResponse,
        routing::get,
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = axum::Router::new()
        .route(
            "/dl/private",
            get(move || async move {
                let to = format!("http://{addr}/dl/ok.torrent");
                (StatusCode::FOUND, [(header::LOCATION, to)])
            }),
        )
        .route(
            "/dl/ok.torrent",
            get(move || {
                let torrent = torrent.clone();
                async move {
                    (
                        [(header::CONTENT_TYPE, "application/x-bittorrent")],
                        torrent,
                    )
                }
            }),
        )
        .route(
            "/dl/hop",
            get(|| async { (StatusCode::FOUND, [(header::LOCATION, "/dl/ok.torrent")]) }),
        )
        .route(
            "/dl/magnet",
            get(move || {
                let magnet = magnet.clone();
                async move { (StatusCode::FOUND, [(header::LOCATION, magnet)]).into_response() }
            }),
        )
        .route(
            "/dl/loop",
            get(|| async { (StatusCode::FOUND, [(header::LOCATION, "/dl/loop")]) }),
        )
        .route("/dl/login", get(|| async { "<html>sign in first</html>" }))
        .route("/dl/gone", get(|| async { StatusCode::NOT_FOUND }));
    tokio::spawn(async move { axum::serve(listener, router).await });
    addr
}

/// An engine that fetches from loopback and LAN hosts (`--fetch-private`),
/// as the stand-in indexer listens on loopback.
fn fetching_private() -> EngineConfig {
    EngineConfig {
        fetch_private: true,
        ..config()
    }
}

/// An add or play whose link is an http(s) .torrent URL: the server fetches
/// it, follows redirects (a redirect to a magnet ends the fetch), and refuses
/// a page that is not a torrent. A loopback indexer needs the opt-in.
#[tokio::test]
async fn torrent_links_are_fetched_by_the_server() {
    let fx = Fixture::new(16 * 1024, &[100_000], 33);
    let hash = fx.info_hash.as_string();
    let torrent = [b"d4:info", fx.meta_info.as_slice(), b"e"].concat();
    let site = indexer(torrent, format!("magnet:?xt=urn:btih:{hash}&dn=fixture")).await;
    let engine = Engine::start(fetching_private()).await;
    let auth = Arc::new(seedpipe_httpd::TokenAuth::new("fetch-token"));
    let addr = serve(seedpipe_httpd::router_with(engine.clone(), auth)).await;
    let headers = [
        ("Authorization", "Bearer fetch-token"),
        ("Content-Type", "application/json"),
    ];
    let add = |path: &str| format!(r#"{{"link":"http://{site}{path}","title":"Fetched"}}"#);
    let created = request(
        addr,
        "POST",
        "/api/v1/torrents",
        &headers,
        add("/dl/hop").as_bytes(),
    )
    .await;
    assert_eq!(
        created.status,
        201,
        "{}",
        String::from_utf8_lossy(&created.body)
    );
    assert_eq!(created.json()["info_hash"], hash.as_str());
    // A redirect to a magnet of the same torrent finds it registered.
    let magnet = format!(r#"{{"link":"http://{site}/dl/magnet","prebuffer_seconds":0}}"#);
    let played = request(addr, "POST", "/api/v1/play", &headers, magnet.as_bytes()).await;
    assert_eq!(
        played.status,
        200,
        "{}",
        String::from_utf8_lossy(&played.body)
    );
    assert_eq!(played.json()["info_hash"], hash.as_str());
    assert_eq!(played.json()["created"], false);
    for path in ["/dl/loop", "/dl/login", "/dl/gone"] {
        let failed = request(
            addr,
            "POST",
            "/api/v1/torrents",
            &headers,
            add(path).as_bytes(),
        )
        .await;
        assert_eq!(failed.status, 502, "{path}");
        assert_eq!(
            failed.json()["type"],
            "urn:seedpipe:problem:torrent-fetch-failed",
            "{path}"
        );
    }
    let closed = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let unreachable = format!(r#"{{"link":"http://{closed}/a.torrent"}}"#);
    let failed = request(
        addr,
        "POST",
        "/api/v1/torrents",
        &headers,
        unreachable.as_bytes(),
    )
    .await;
    assert_eq!(failed.status, 502);
    for bad in [
        "ftp://example.com/a.torrent",
        "http://user:pw@example.com/a.torrent",
    ] {
        let body = format!(r#"{{"link":"{bad}"}}"#);
        let refused = request(addr, "POST", "/api/v1/torrents", &headers, body.as_bytes()).await;
        assert_eq!(refused.status, 400, "{bad}");
    }
    engine.shutdown().await;
}

/// By default a `.torrent` link may not lead to loopback, the LAN or link-local
/// addresses (NEW-API-2): written in the URL, or reached by resolving a name.
/// The indexer is never contacted.
#[tokio::test]
async fn torrent_links_to_private_hosts_are_refused() {
    let indexer = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = indexer.local_addr().unwrap().port();
    let engine = Engine::start(config()).await;
    let auth = Arc::new(seedpipe_httpd::TokenAuth::new("fetch-token"));
    let addr = serve(seedpipe_httpd::router_with(engine.clone(), auth)).await;
    let headers = [
        ("Authorization", "Bearer fetch-token"),
        ("Content-Type", "application/json"),
    ];
    for host in [
        format!("127.0.0.1:{port}"),
        format!("[::ffff:127.0.0.1]:{port}"),
        "169.254.169.254".to_owned(),
        "192.168.1.1".to_owned(),
        format!("localhost:{port}"),
    ] {
        let link = format!(r#"{{"link":"http://{host}/a.torrent"}}"#);
        for path in ["/api/v1/torrents", "/api/v1/play"] {
            let refused = request(addr, "POST", path, &headers, link.as_bytes()).await;
            assert_eq!(refused.status, 502, "{host} {path}");
            let detail = refused.json()["detail"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            assert!(
                detail.contains("--fetch-private"),
                "{host} {path}: {detail}"
            );
        }
    }
    assert!(
        futures::FutureExt::now_or_never(indexer.accept()).is_none(),
        "the loopback indexer was reached"
    );
    engine.shutdown().await;
}

/// A SOCKS5 proxy (no authentication) that sends every connection to
/// `target`, whatever host it names: a public indexer, as far as the fetch
/// can tell.
#[cfg(feature = "proxy")]
async fn socks_to(target: SocketAddr) -> SocketAddr {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 262];
                client.read_exact(&mut buf[..2]).await?;
                let methods = usize::from(buf[1]);
                client.read_exact(&mut buf[..methods]).await?;
                client.write_all(&[5, 0]).await?;
                client.read_exact(&mut buf[..4]).await?; // VER CMD RSV ATYP
                let rest = match buf[3] {
                    1 => 4 + 2,
                    4 => 16 + 2,
                    _ => {
                        client.read_exact(&mut buf[..1]).await?;
                        usize::from(buf[0]) + 2
                    }
                };
                client.read_exact(&mut buf[..rest]).await?;
                client.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
                let mut upstream = tokio::net::TcpStream::connect(target).await?;
                tokio::io::copy_bidirectional(&mut client, &mut upstream).await?;
                std::io::Result::Ok(())
            });
        }
    });
    addr
}

/// Through a SOCKS5 proxy the proxy resolves names, so a public-looking name
/// is fetched (the proxy takes it to the loopback indexer); but a redirect to
/// an address written in the URL (loopback here) is refused, as on every hop.
#[cfg(feature = "proxy")]
#[tokio::test]
async fn redirects_to_private_hosts_are_refused() {
    let fx = Fixture::new(16 * 1024, &[100_000], 34);
    let hash = fx.info_hash.as_string();
    let torrent = [b"d4:info", fx.meta_info.as_slice(), b"e"].concat();
    let site = indexer(torrent, format!("magnet:?xt=urn:btih:{hash}")).await;
    let proxy = format!("socks5://{}", socks_to(site).await);
    let engine = Engine::start(EngineConfig {
        egress: Some(seedpipe_wire::Egress::Socks5(
            seedpipe_wire::Socks5Proxy::parse(&proxy).unwrap(),
        )),
        ..config()
    })
    .await;
    let auth = Arc::new(seedpipe_httpd::TokenAuth::new("fetch-token"));
    let addr = serve(seedpipe_httpd::router_with(engine.clone(), auth)).await;
    let headers = [
        ("Authorization", "Bearer fetch-token"),
        ("Content-Type", "application/json"),
    ];
    let add = |path: &str| format!(r#"{{"link":"http://indexer.example{path}"}}"#);
    let fetched = request(
        addr,
        "POST",
        "/api/v1/torrents",
        &headers,
        add("/dl/hop").as_bytes(),
    )
    .await;
    assert_eq!(
        fetched.status,
        201,
        "{}",
        String::from_utf8_lossy(&fetched.body)
    );
    let refused = request(
        addr,
        "POST",
        "/api/v1/torrents",
        &headers,
        add("/dl/private").as_bytes(),
    )
    .await;
    assert_eq!(refused.status, 502);
    let detail = refused.json()["detail"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(detail.contains("--fetch-private"), "{detail}");
    engine.shutdown().await;
}

/// A `.torrent` link leaves only as the engine's egress says: behind an
/// unreachable SOCKS5 proxy the fetch fails, and the indexer is never
/// contacted directly.
#[cfg(feature = "proxy")]
#[tokio::test]
async fn torrent_links_are_fetched_only_through_the_egress() {
    let indexer = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy = format!("socks5://{}", closed.local_addr().unwrap());
    drop(closed);
    let proxy = seedpipe_wire::Socks5Proxy::parse(&proxy).unwrap();
    let engine = Engine::start(EngineConfig {
        egress: Some(seedpipe_wire::Egress::Socks5(proxy)),
        ..fetching_private()
    })
    .await;
    let auth = Arc::new(seedpipe_httpd::TokenAuth::new("fetch-token"));
    let addr = serve(seedpipe_httpd::router_with(engine.clone(), auth)).await;
    let headers = [
        ("Authorization", "Bearer fetch-token"),
        ("Content-Type", "application/json"),
    ];
    let site = indexer.local_addr().unwrap();
    let link = format!(r#"{{"link":"http://{site}/a.torrent"}}"#);
    for path in ["/api/v1/torrents", "/api/v1/play"] {
        let failed = request(addr, "POST", path, &headers, link.as_bytes()).await;
        assert_eq!(failed.status, 502, "{path}");
        assert_eq!(
            failed.json()["type"],
            "urn:seedpipe:problem:torrent-fetch-failed",
            "{path}"
        );
    }
    // A direct connection would be waiting to be accepted by now.
    assert!(
        futures::FutureExt::now_or_never(indexer.accept()).is_none(),
        "the indexer was reached outside the proxy"
    );
    engine.shutdown().await;
}

/// `/seedpipe.js` serves the Lampa plugin to anyone (it holds no secret), as a
/// script, whatever cache-busting query Lampa appends.
#[cfg(feature = "lampa")]
#[tokio::test]
async fn the_lampa_plugin_is_served_without_a_token() {
    let engine = Engine::start(config()).await;
    let auth = Arc::new(seedpipe_httpd::TokenAuth::new("plugin-token"));
    let addr = serve(seedpipe_httpd::router_with(engine.clone(), auth)).await;
    let script = get(addr, "/seedpipe.js?logged=false&reset=0.42&origin=bG9jYWw=").await;
    assert_eq!(script.status, 200);
    assert!(
        script
            .header("content-type")
            .is_some_and(|t| t.starts_with("text/javascript"))
    );
    assert_eq!(script.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(
        script.header("access-control-allow-origin"),
        Some("*"),
        "Lampa also downloads it by XHR for its offline copy"
    );
    let text = String::from_utf8(script.body).unwrap();
    assert!(text.contains("seedpipe_plugin_ready") && text.contains("/api/v1/play"));
    let api = get(addr, "/api/v1/torrents").await;
    assert_eq!(api.status, 401, "the API itself still needs the token");
    engine.shutdown().await;
}

/// One call picks the main video, starts warming it and returns a signed URL
/// a player can open without the token.
#[tokio::test]
async fn play_returns_a_signed_url_for_the_main_file() {
    use seedpipe_engine::AddOptions;
    let named: Vec<(String, u64)> = [("sample.mkv", 20_000u64), ("Movie.mkv", 300_000)]
        .iter()
        .map(|(n, l)| (n.to_string(), *l))
        .collect();
    let fx = Fixture::named(16 * 1024, &named, 21);
    let engine = Engine::start(config()).await;
    let peers = vec![support::seeder(&fx, support::Faults::default()).await];
    engine
        .add(
            fx.meta(),
            AddOptions {
                peers,
                ..AddOptions::default()
            },
        )
        .unwrap();
    let auth = Arc::new(seedpipe_httpd::TokenAuth::new("play-token"));
    let addr = serve(seedpipe_httpd::router_with(engine.clone(), auth)).await;
    let token = ("Authorization", "Bearer play-token");
    let json = ("Content-Type", "application/json");
    let hash = fx.info_hash.as_string();
    let body = format!(r#"{{"link":"{hash}"}}"#);
    let unauthenticated = request(addr, "POST", "/api/v1/play", &[json], body.as_bytes()).await;
    assert_eq!(unauthenticated.status, 401);
    let form = request(addr, "POST", "/api/v1/play", &[token], body.as_bytes()).await;
    assert_eq!(form.status, 415);
    let played = request(
        addr,
        "POST",
        "/api/v1/play",
        &[token, json],
        body.as_bytes(),
    )
    .await;
    assert_eq!(played.status, 200);
    let play = played.json();
    assert_eq!(play["info_hash"], hash.as_str());
    assert_eq!(play["created"], false);
    assert_eq!(play["file_index"], 1);
    assert_eq!(play["file_name"], "Movie.mkv");
    assert_eq!(play["start_bytes"], 0);
    assert_eq!(play["prebuffer"]["file_index"], 1);
    // No prebuffer_seconds: Auto.
    assert_eq!(play["prebuffer"]["auto"], true, "{play}");
    assert!(play["expires_in_seconds"].as_u64() > Some(0));
    // Absolute on the host the request named.
    let url = play["url"].as_str().unwrap();
    let path = url.strip_prefix(&format!("http://{addr}")).unwrap();
    assert!(path.starts_with(&format!("/stream/{hash}/1/Movie.mkv?playback=")));
    let playlist = play["playlist"].as_str().unwrap();
    assert!(playlist.starts_with(&format!("http://{addr}/playlist/{hash}.m3u?playback=")));
    let media = request(addr, "GET", path, &[("Range", "bytes=0-99")], &[]).await;
    assert_eq!(media.status, 206);
    assert_eq!(media.body, fx.data[20_000..20_100]);

    let quiet = format!(r#"{{"link":"{hash}","file":0,"prebuffer_seconds":0}}"#);
    let none = request(
        addr,
        "POST",
        "/api/v1/play",
        &[token, json],
        quiet.as_bytes(),
    )
    .await;
    assert_eq!(none.status, 200);
    assert!(none.json().get("prebuffer").is_none());
    assert_eq!(none.json()["file_index"], 0);
    let auto = format!(r#"{{"link":"{hash}","file":1,"prebuffer_seconds":"auto"}}"#);
    let auto = request(
        addr,
        "POST",
        "/api/v1/play",
        &[token, json],
        auto.as_bytes(),
    )
    .await;
    assert_eq!(auto.status, 200);
    assert_eq!(auto.json()["prebuffer"]["auto"], true);
    let fixed = format!(r#"{{"link":"{hash}","file":1,"prebuffer_seconds":3}}"#);
    let fixed = request(
        addr,
        "POST",
        "/api/v1/play",
        &[token, json],
        fixed.as_bytes(),
    )
    .await;
    assert_eq!(fixed.status, 200);
    assert_eq!(fixed.json()["prebuffer"]["auto"], false);
    assert_eq!(fixed.json()["prebuffer"]["seconds"], 3.0);
    let bad = format!(r#"{{"link":"{hash}","file":1,"prebuffer_seconds":"soon"}}"#);
    let bad = request(addr, "POST", "/api/v1/play", &[token, json], bad.as_bytes()).await;
    assert_eq!(bad.status, 400);
    assert_eq!(
        bad.json()["type"],
        "urn:seedpipe:problem:invalid-play-request"
    );
    let padding = format!(r#"{{"link":"{hash}","file":9}}"#);
    let missing = request(
        addr,
        "POST",
        "/api/v1/play",
        &[token, json],
        padding.as_bytes(),
    )
    .await;
    assert_eq!(missing.status, 404);
    // A bad lifetime is refused before the link is added.
    let early = r#"{"link":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","ttl_seconds":0}"#;
    let refused = request(
        addr,
        "POST",
        "/api/v1/play",
        &[token, json],
        early.as_bytes(),
    )
    .await;
    assert_eq!(refused.status, 400);
    assert_eq!(
        refused.json()["type"],
        "urn:seedpipe:problem:invalid-playback-ttl"
    );
    assert!(engine.add_jobs().is_empty(), "no add was started");
    let unknown = r#"{"link":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#;
    let failed = request(
        addr,
        "POST",
        "/api/v1/play",
        &[token, json],
        unknown.as_bytes(),
    )
    .await;
    assert_eq!(
        failed.status, 502,
        "no peers anywhere: metadata-unavailable"
    );
    engine.shutdown().await;
}

/// Served requests are counted and timed by route family and status class.
#[tokio::test]
async fn http_requests_are_counted_by_family() {
    let engine = Engine::start(config()).await;
    let addr = serve(seedpipe_httpd::router(engine.clone())).await;
    let missing = "/stream/0123456789abcdef0123456789abcdef01234567/0";
    assert_eq!(get(addr, "/healthz").await.status, 200);
    assert_eq!(get(addr, missing).await.status, 404);
    let metrics = String::from_utf8(get(addr, "/metrics").await.body).unwrap();
    let value = |series: &str| -> u64 {
        metrics
            .lines()
            .find_map(|line| line.strip_prefix(series))
            .and_then(|rest| rest.trim().parse().ok())
            .unwrap_or_else(|| panic!("no {series}"))
    };
    assert!(value(r#"seedpipe_http_requests_total{family="health",code="2xx"}"#) >= 1);
    assert!(value(r#"seedpipe_http_requests_total{family="stream",code="4xx"}"#) >= 1);
    let timed = r#"seedpipe_http_request_duration_seconds_count{family="stream"}"#;
    assert!(value(timed) >= 1);
    engine.shutdown().await;
}

/// Media info is read from the header bytes in memory: nothing before the
/// file is read, then its container and duration.
#[tokio::test]
async fn media_info_comes_from_the_resident_header() {
    use seedpipe_engine::AddOptions;
    let len = 200_000;
    let mut data = support::matroska(len, 5_400_000.0, 3);
    data.extend_from_slice(&[7; 100]);
    let files = [
        ("film.mkv".to_owned(), len as u64),
        ("film.nfo".to_owned(), 100),
    ];
    let fx = Fixture::with_data(16 * 1024, &files, data);
    let engine = Engine::start(config()).await;
    let peers = vec![support::seeder(&fx, support::Faults::default()).await];
    engine
        .add(
            fx.meta(),
            AddOptions {
                peers,
                ..AddOptions::default()
            },
        )
        .unwrap();
    let addr = serve(seedpipe_httpd::router(engine.clone())).await;
    let hash = fx.info_hash.as_string();
    let info = format!("/api/v1/torrents/{hash}/files/0/info");
    let before = get(addr, &info).await.json();
    assert_eq!(before["header_resident"], false);
    assert_eq!(before["content_type"], "video/x-matroska");
    assert!(before["container"].is_null() && before["duration_ms"].is_null());
    let head = request(
        addr,
        "GET",
        &format!("/stream/{hash}/0"),
        &[("Range", "bytes=0-65535")],
        &[],
    )
    .await;
    assert_eq!(head.status, 206);
    let after = get(addr, &info).await.json();
    assert_eq!(after["header_resident"], true);
    assert_eq!(after["container"], "matroska");
    assert_eq!(after["duration_ms"], 5_400_000);
    assert_eq!(after["duration_source"], "header");
    let padding = format!("/api/v1/torrents/{hash}/files/3/info");
    assert_eq!(get(addr, &padding).await.status, 404);
    engine.shutdown().await;
}

/// A caller's own prebuffer session is not moved by the file's shared one,
/// is addressed by its id, and a torrent holds at most four of them.
#[tokio::test]
async fn prebuffer_sessions_of_ones_own_are_not_moved() {
    use seedpipe_engine::AddOptions;
    let fx = Fixture::new(64 * 1024, &[16 << 20, 4096], 41);
    let engine = Engine::start(config()).await;
    let peers = vec![support::seeder(&fx, support::Faults::default()).await];
    engine
        .add(
            fx.meta(),
            AddOptions {
                peers,
                ..AddOptions::default()
            },
        )
        .unwrap();
    let addr = serve(seedpipe_httpd::router(engine.clone())).await;
    let base = format!(
        "/api/v1/torrents/{}/files/0/prebuffer",
        fx.info_hash.as_string()
    );
    let json = ("Content-Type", "application/json");
    let post = |path: String, body: &'static str| async move {
        request(addr, "POST", &path, &[json], body.as_bytes()).await
    };
    let shared = post(base.clone(), r#"{"start_bytes":0,"seconds":1}"#).await;
    assert_eq!(shared.status, 200);
    let shared = shared.json();
    assert_eq!(shared["shared"], true);
    let own = post(
        base.clone(),
        r#"{"start_bytes":8388608,"seconds":1,"new_session":true}"#,
    )
    .await
    .json();
    assert_eq!(own["shared"], false);
    assert_ne!(own["session_id"], shared["session_id"]);
    let own_path = format!("{base}/{}", own["session_id"]);
    // Another caller moves the shared session; the own one stays put.
    let moved = post(base.clone(), r#"{"start_bytes":4194304}"#)
        .await
        .json();
    assert_eq!(moved["session_id"], shared["session_id"]);
    assert_eq!(moved["start_bytes"], 4194304);
    let kept = get(addr, &own_path).await.json();
    assert_eq!(kept["start_bytes"], 8388608);
    assert_eq!(get(addr, &base).await.json()["start_bytes"], 4194304);
    // The owner moves its own session by id.
    let refreshed = post(own_path.clone(), r#"{"start_bytes":12582912}"#).await;
    assert_eq!(refreshed.json()["start_bytes"], 12582912);
    assert_eq!(get(addr, &base).await.json()["start_bytes"], 4194304);
    // Four own sessions at most.
    for _ in 0..3 {
        let opened = post(base.clone(), r#"{"new_session":true}"#).await;
        assert_eq!(opened.status, 200);
    }
    let full = post(base.clone(), r#"{"new_session":true}"#).await;
    assert_eq!(full.status, 503);
    assert_eq!(
        full.json()["type"],
        "urn:seedpipe:problem:prebuffer-sessions-full"
    );
    assert_eq!(
        request(addr, "DELETE", &own_path, &[], &[]).await.status,
        204
    );
    assert_eq!(get(addr, &own_path).await.status, 404);
    assert_eq!(
        request(addr, "DELETE", &own_path, &[], &[]).await.status,
        404
    );
    let reopened = post(base.clone(), r#"{"new_session":true}"#).await;
    assert_eq!(reopened.status, 200, "a slot freed up");
    let unknown = format!("{base}/999999");
    assert_eq!(post(unknown.clone(), "{}").await.status, 404);
    assert_eq!(get(addr, &unknown).await.status, 404);
    engine.shutdown().await;
}

/// Playlist links use the request's Host unless a public origin is set, and
/// forwarded headers count only behind --trust-proxy.
#[tokio::test]
async fn playlist_links_follow_the_public_origin_and_trusted_proxies() {
    use seedpipe_httpd::{PublicOrigin, router, with_public_origin};
    let named: Vec<(String, u64)> = [("E01.mkv", 5000u64), ("E02.mkv", 5000)]
        .iter()
        .map(|(n, l)| (n.to_string(), *l))
        .collect();
    let fx = Fixture::named(16 * 1024, &named, 9);
    let engine = stored_engine(&[&fx]).await;
    let path = format!("/playlist/{}.m3u", fx.info_hash.as_string());
    let forwarded = [
        ("X-Forwarded-Host", "media.example"),
        ("X-Forwarded-Proto", "https"),
    ];
    let first_link = |resp: Resp| -> String {
        let body = String::from_utf8(resp.body).unwrap();
        let link = body.lines().find(|l| l.contains("/stream/")).unwrap();
        link.split("/stream/").next().unwrap().to_owned()
    };
    let plain = serve(router(engine.clone())).await;
    let ignored = request(plain, "GET", &path, &forwarded, &[]).await;
    assert_eq!(first_link(ignored), format!("http://{plain}"));
    let trusting = serve(with_public_origin(
        router(engine.clone()),
        PublicOrigin {
            origin: None,
            trust_proxy: true,
        },
    ))
    .await;
    let proxied = request(trusting, "GET", &path, &forwarded, &[]).await;
    assert_eq!(first_link(proxied), "https://media.example");
    let fixed = serve(with_public_origin(
        router(engine.clone()),
        PublicOrigin {
            origin: Some("https://tv.example:8443".into()),
            trust_proxy: false,
        },
    ))
    .await;
    let public = request(fixed, "GET", &path, &forwarded, &[]).await;
    assert_eq!(first_link(public), "https://tv.example:8443");
    engine.shutdown().await;
}

/// An uploaded file can be temporary too: the form takes `temporary`, and an
/// upload without it keeps the torrent.
#[tokio::test]
async fn an_uploaded_torrent_can_be_temporary() {
    let fx = Fixture::new(16 * 1024, &[100_000], 35);
    let torrent = [b"d4:info", fx.meta_info.as_slice(), b"e"].concat();
    let engine = Engine::start(fetching_private()).await;
    let auth = Arc::new(seedpipe_httpd::TokenAuth::new("temp-token"));
    let addr = serve(seedpipe_httpd::router_with(engine.clone(), auth)).await;
    let headers = [
        ("Authorization", "Bearer temp-token"),
        ("Content-Type", "multipart/form-data; boundary=fixture"),
    ];
    let form = |temporary: Option<&str>| {
        let field = temporary.map_or_else(String::new, |value| {
            format!(
                "--fixture\r\nContent-Disposition: form-data; name=\"temporary\"\r\n\r\n{value}\r\n"
            )
        });
        [
            field.as_bytes(),
            b"--fixture\r\nContent-Disposition: form-data; name=\"torrent\"; filename=\"f.torrent\"\r\n\r\n",
            &torrent,
            b"\r\n--fixture--\r\n",
        ]
        .concat()
    };
    let add =
        async |body: Vec<u8>| request(addr, "POST", "/api/v1/torrents", &headers, &body).await;
    let refused = add(form(Some("yes"))).await;
    assert_eq!(refused.status, 400);
    assert_eq!(
        refused.json()["type"],
        "urn:seedpipe:problem:invalid-temporary"
    );
    let created = add(form(Some("true"))).await;
    assert_eq!(created.status, 201);
    assert_eq!(created.json()["temporary"], true);
    let kept = add(form(None)).await;
    assert_eq!(kept.status, 200);
    assert!(kept.json().get("temporary").is_none());
    engine.shutdown().await;
}

/// Adding a temporary torrent again and asking for its playback link count as
/// use: each starts the idle wait again. One left alone goes.
#[tokio::test]
async fn adds_and_playback_links_hold_a_temporary_torrent() {
    let fixtures = [36, 37, 38].map(|seed| Fixture::new(16 * 1024, &[100_000], seed));
    let engine = Engine::start(EngineConfig {
        temporary_linger: Duration::from_secs(3),
        ..config()
    })
    .await;
    let auth = Arc::new(seedpipe_httpd::TokenAuth::new("temp-token"));
    let addr = serve(seedpipe_httpd::router_with(engine.clone(), auth)).await;
    let add = async |fx: &Fixture| {
        let body = [
            b"--fixture\r\nContent-Disposition: form-data; name=\"temporary\"\r\n\r\ntrue\r\n--fixture\r\nContent-Disposition: form-data; name=\"torrent\"; filename=\"f.torrent\"\r\n\r\nd4:info".as_slice(),
            &fx.meta_info,
            b"e\r\n--fixture--\r\n",
        ]
        .concat();
        let headers = [
            ("Authorization", "Bearer temp-token"),
            ("Content-Type", "multipart/form-data; boundary=fixture"),
        ];
        request(addr, "POST", "/api/v1/torrents", &headers, &body)
            .await
            .status
    };
    for fx in &fixtures {
        assert_eq!(add(fx).await, 201);
    }
    let [added, linked, alone] = &fixtures;
    let playback = format!("/api/v1/torrents/{}/playback", linked.info_hash.as_string());
    let headers = [
        ("Authorization", "Bearer temp-token"),
        ("Content-Type", "application/json"),
    ];
    // The sweep runs every 5 s: an unused torrent is gone by the third one.
    let until = std::time::Instant::now() + Duration::from_secs(12);
    while std::time::Instant::now() < until {
        assert_eq!(add(added).await, 200, "added again, not anew");
        let link = request(addr, "POST", &playback, &headers, b"{}").await;
        assert_eq!(link.status, 200);
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert!(engine.get(&alone.info_hash).is_none(), "nothing used it");
    engine.shutdown().await;
}

/// `"temporary": true` adds a torrent to play without keeping it; an add
/// without the flag keeps it from then on. Anything but a boolean is refused.
#[tokio::test]
async fn a_json_add_can_be_temporary() {
    let fx = Fixture::new(16 * 1024, &[100_000], 34);
    let torrent = [b"d4:info", fx.meta_info.as_slice(), b"e"].concat();
    let hash = fx.info_hash.as_string();
    let site = indexer(torrent, format!("magnet:?xt=urn:btih:{hash}")).await;
    let engine = Engine::start(fetching_private()).await;
    let auth = Arc::new(seedpipe_httpd::TokenAuth::new("temp-token"));
    let addr = serve(seedpipe_httpd::router_with(engine.clone(), auth)).await;
    let headers = [
        ("Authorization", "Bearer temp-token"),
        ("Content-Type", "application/json"),
    ];
    let add = |extra: &str| format!(r#"{{"link":"http://{site}/dl/hop"{extra}}}"#);
    let refused = request(
        addr,
        "POST",
        "/api/v1/torrents",
        &headers,
        add(r#","temporary":"yes""#).as_bytes(),
    )
    .await;
    assert_eq!(refused.status, 400);
    assert_eq!(
        refused.json()["type"],
        "urn:seedpipe:problem:invalid-temporary"
    );
    let created = request(
        addr,
        "POST",
        "/api/v1/torrents",
        &headers,
        add(r#","temporary":true"#).as_bytes(),
    )
    .await;
    assert_eq!(
        created.status,
        201,
        "{}",
        String::from_utf8_lossy(&created.body)
    );
    assert_eq!(created.json()["temporary"], true);
    let kept = request(
        addr,
        "POST",
        "/api/v1/torrents",
        &headers,
        add("").as_bytes(),
    )
    .await;
    assert_eq!(kept.status, 200);
    assert!(kept.json().get("temporary").is_none());
    engine.shutdown().await;
}
