//! HTTPS end to end on the ring crypto provider: the listener from
//! `tls_acceptor` and a client from `http_client`, which verifies the server
//! against the given root.

#![allow(clippy::unwrap_used)]

/// Self-signed P-256 certificate for 127.0.0.1 and localhost, valid until 2126.
const CERT: &str = "-----BEGIN CERTIFICATE-----
MIIBpDCCAUqgAwIBAgIUIfYbIklGNFf9hVxsGWyw/NoK1ZEwCgYIKoZIzj0EAwIw
GDEWMBQGA1UEAwwNc2VlZHBpcGUgdGVzdDAgFw0yNjEyMDEwODEyNTZaGA8yMTI2
MTEwNzA4MTI1NlowGDEWMBQGA1UEAwwNc2VlZHBpcGUgdGVzdDBZMBMGByqGSM49
AgEGCCqGSM49AwEHA0IABAe2SGt54az6L+3DSBQg/fB6+nxWaCTPCosV9NHgl5rX
+p1rXqt5NZRg/CakvBL8m2nfeYmaxXAZ4B2WkMKAZ9ijcDBuMB0GA1UdDgQWBBSv
Ujx8wpWUXCaRsssjEqqjLXrxmTAaBgNVHREEEzARhwR/AAABgglsb2NhbGhvc3Qw
DAYDVR0TAQH/BAIwADAOBgNVHQ8BAf8EBAMCB4AwEwYDVR0lBAwwCgYIKwYBBQUH
AwEwCgYIKoZIzj0EAwIDSAAwRQIhAO0RNjKbRZLGqwTkiyjJx3Ye+JUSplYbST+H
NIWXnU3RAiBh/OanM6LsUzMM7mp7JyMkWHxwOUSY1fY9jW7X4ChUTg==
-----END CERTIFICATE-----
";

/// The key for [`CERT`]; generated for this test and used nowhere else.
const KEY: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQg6PgAF/00Yu61P0av
8CbNYVYjypjuxWjNAAAjhNf4yhihRANCAAQHtkhreeGs+i/tw0gUIP3wevp8Vmgk
zwqLFfTR4Jea1/qda16reTWUYPwmpLwS/Jtp33mJmsVwGeAdlpDCgGfY
-----END PRIVATE KEY-----
";

#[tokio::test]
async fn https_round_trip_on_ring() {
    let dir = std::env::temp_dir().join(format!("seedpipe-tls-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (cert, key) = (dir.join("cert.pem"), dir.join("key.pem"));
    std::fs::write(&cert, CERT).unwrap();
    std::fs::write(&key, KEY).unwrap();
    let tls = seedpipe_httpd::tls_acceptor(&cert, &key);
    std::fs::remove_dir_all(&dir).unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = axum::Router::new().route("/", axum::routing::get(|| async { "over TLS" }));
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(seedpipe_httpd::serve_tls_router(
        app,
        listener,
        async {
            let _ = stopped.await;
        },
        tls.unwrap(),
    ));

    let root = reqwest::Certificate::from_pem(CERT.as_bytes()).unwrap();
    let client = seedpipe_engine::http_client()
        .tls_certs_only([root])
        .no_proxy()
        .build()
        .unwrap();
    let response = client
        .get(format!("https://127.0.0.1:{port}/"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(response.text().await.unwrap(), "over TLS");

    // A server the root does not vouch for is refused.
    let other = seedpipe_engine::http_client().no_proxy().build().unwrap();
    assert!(
        other
            .get(format!("https://127.0.0.1:{port}/"))
            .send()
            .await
            .is_err()
    );

    stop.send(()).unwrap();
    server.await.unwrap().unwrap();
}

/// A P-521 key, which ring cannot sign with; generated for this test only.
const P521_KEY: &str = "-----BEGIN PRIVATE KEY-----
MIHuAgEAMBAGByqGSM49AgEGBSuBBAAjBIHWMIHTAgEBBEIA7ErhBT0l05ejwE+Z
lplaolKVaLY3wxWoDLstoZYSmYJA4XvxvMTNcpOg9eROhMQzfdhHhFyP4eGx52tR
SmQrPfWhgYkDgYYABACZzo47rUeVT6VONmxeU6qvFXnDjA8s1yZP/0226N5AggjM
QhFM/ewHDBOnxnqkXndFozpOso/FNvsg2F4INIEPUgBEE9UsMWQaq3J3lgGFvw62
3TtgEfxE+2jHLBzPuT9PsLIh1oJYPXirg+HiDYn+KZ9aQKWU8WVU4dD7yeOX7iLD
eQ==
-----END PRIVATE KEY-----
";

#[test]
fn p521_key_is_refused_with_the_supported_kinds() {
    let dir = std::env::temp_dir().join(format!("seedpipe-tls-p521-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (cert, key) = (dir.join("cert.pem"), dir.join("key.pem"));
    std::fs::write(&cert, CERT).unwrap();
    std::fs::write(&key, P521_KEY).unwrap();
    let result = seedpipe_httpd::tls_acceptor(&cert, &key);
    std::fs::remove_dir_all(&dir).unwrap();

    let message = result.err().unwrap().to_string();
    assert!(
        message.contains("supported keys: RSA, ECDSA P-256 or P-384, Ed25519"),
        "{message}"
    );
}

/// Test the ordinary TorrServer address over a real, verified TLS connection:
/// Basic credentials are enough for the control API, and native API auth is
/// still independent. No private player key or preload is involved.
#[tokio::test]
async fn tls_torrserver_ordinary_basic_control() {
    use reqwest::{Method, StatusCode};
    use std::sync::Arc;
    let dir = std::env::temp_dir().join(format!("seedpipe-tls-compat-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (cert, key) = (dir.join("cert.pem"), dir.join("key.pem"));
    std::fs::write(&cert, CERT).unwrap();
    std::fs::write(&key, KEY).unwrap();
    let tls = seedpipe_httpd::tls_acceptor(&cert, &key);
    std::fs::remove_dir_all(&dir).unwrap();

    let engine = seedpipe_engine::Engine::start(seedpipe_engine::EngineConfig {
        dht: false,
        listen: None,
        ..Default::default()
    })
    .await;
    let native: Arc<dyn seedpipe_httpd::Authenticator> =
        Arc::new(seedpipe_httpd::TokenAuth::new("native-tls-test"));
    let app = seedpipe_httpd::with_torrserver(
        seedpipe_httpd::router_with(engine.clone(), native.clone()),
        engine.clone(),
        native,
        seedpipe_httpd::TorrServerAuth::new("lampa", "compat-tls-test").unwrap(),
    );
    let app = seedpipe_httpd::with_cors(
        app,
        seedpipe_httpd::CorsOrigins::new(["https://lampa.example".to_owned()]).unwrap(),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("https://{}", listener.local_addr().unwrap());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(seedpipe_httpd::serve_tls_router(
        app,
        listener,
        async {
            let _ = stopped.await;
        },
        tls.unwrap(),
    ));

    let client = seedpipe_engine::http_client()
        .tls_certs_only([reqwest::Certificate::from_pem(CERT.as_bytes()).unwrap()])
        .no_proxy()
        .build()
        .unwrap();
    let settings = format!("{origin}/torrserver/settings");
    let request = || {
        client
            .post(&settings)
            .header(
                "Content-Type",
                "application/x-www-form-urlencoded; charset=UTF-8",
            )
            .body(r#"{"action":"get"}"#)
    };
    let response = request().send().await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(
        response
            .headers()
            .get("www-authenticate")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("Basic")
    );
    assert_eq!(
        request()
            .basic_auth("lampa", Some("wrong"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let response = request()
        .basic_auth("lampa", Some("compat-tls-test"))
        .header("Origin", "https://lampa.example")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get("access-control-allow-origin")
            .unwrap(),
        "https://lampa.example"
    );
    let value: serde_json::Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert!(value["CacheSize"].as_u64().unwrap() > 0);

    let cors = client
        .request(Method::OPTIONS, &settings)
        .header("Origin", "https://lampa.example")
        .header("Access-Control-Request-Method", "POST")
        .header(
            "Access-Control-Request-Headers",
            "authorization,content-type",
        )
        .send()
        .await
        .unwrap();
    assert!(cors.status().is_success());
    assert_eq!(
        cors.headers().get("access-control-allow-origin").unwrap(),
        "https://lampa.example"
    );
    let echo = client
        .get(format!("{origin}/torrserver/echo"))
        .basic_auth("lampa", Some("compat-tls-test"))
        .send()
        .await
        .unwrap();
    assert_eq!(echo.status(), StatusCode::OK);
    let native_route = format!("{origin}/api/v1/torrents");
    assert_eq!(
        client
            .get(&native_route)
            .basic_auth("lampa", Some("compat-tls-test"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client
            .get(&native_route)
            .bearer_auth("native-tls-test")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        request()
            .bearer_auth("native-tls-test")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let range = client
        .get(format!("{origin}/torrserver/download/1"))
        .basic_auth("lampa", Some("compat-tls-test"))
        .header("Range", "bytes=0-4095")
        .send()
        .await
        .unwrap();
    assert_eq!(range.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        range.headers().get("content-range").unwrap(),
        "bytes 0-4095/1048576"
    );
    assert_eq!(range.bytes().await.unwrap().len(), 4096);

    stop.send(()).unwrap();
    server.await.unwrap().unwrap();
    engine.shutdown().await;
}
