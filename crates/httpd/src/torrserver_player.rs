//! Optional, read-only media grants for TorrServer clients that cannot pass
//! Basic auth to their external players. A private, independent capability
//! identifies a player namespace, but playback of any file still requires a
//! prior successful, Basic-authenticated preload for that file.
//!
//! The namespace's secret is never returned, logged or used as a control
//! credential. The deployment's HTTP access logs must redact this URL just
//! as they would signed playback links.

use std::{
    collections::HashMap,
    env,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Router,
    extract::{OriginalUri, Request, State},
    http::{Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use seedpipe_wire::Id20;

use crate::{
    Authenticator, TorrServerAuth,
    torrserver::{self, Mode},
    torrserver_auth::{Gate, require_compat},
};

const PREFIX: &str = "/torrserver/p/";
const MAX_GRANTS: usize = 1024;
const TTL: Duration = Duration::from_secs(crate::DEFAULT_PLAYBACK_TTL_SECS);
type FileKey = (Id20, u32);

/// The marker can only be placed by a request that matched an unexpired media
/// grant. The Basic gate still enforces the transport and origin boundaries
/// before honoring it.
#[derive(Clone, Copy)]
pub(crate) struct AuthorizedPlay;

#[derive(Clone)]
pub(crate) struct PlayerGrants {
    key: Arc<[u8; 64]>,
    entries: Arc<Mutex<HashMap<FileKey, Instant>>>,
}

impl PlayerGrants {
    /// Configure an independent 256-bit random value represented by exactly
    /// 64 lowercase hex characters (not a username, password, or token).
    pub(crate) fn new(key: &str) -> Result<Self, String> {
        if key.len() != 64 || !key.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(
                "SEEDPIPE_TORRSERVER_PLAYER_KEY must be 64 lowercase hex characters".into(),
            );
        }
        let key = <[u8; 64]>::try_from(key.as_bytes()).map_err(|_| "invalid player key")?;
        Ok(Self {
            key: Arc::new(key),
            entries: Arc::default(),
        })
    }

    pub(crate) fn from_env() -> Result<Option<Self>, String> {
        match env::var("SEEDPIPE_TORRSERVER_PLAYER_KEY") {
            Ok(key) => Self::new(&key).map(Some),
            Err(env::VarError::NotPresent) => Ok(None),
            Err(_) => Err("invalid SEEDPIPE_TORRSERVER_PLAYER_KEY".into()),
        }
    }

    fn key_matches(&self, candidate: &str) -> bool {
        // Constant time in the secret's content; its length is public.
        candidate.len() == 64
            && self
                .key
                .iter()
                .zip(candidate.bytes())
                .fold(0u8, |acc, (a, b)| acc | (*a ^ b))
                == 0
    }

    /// The rest of the original path, only for this exact private namespace.
    fn local_path<'a>(&self, path: &'a str) -> Option<&'a str> {
        let path = path.strip_prefix(PREFIX)?;
        let (candidate, rest) = path.split_once('/').unwrap_or((path, ""));
        self.key_matches(candidate).then_some(rest)
    }

    fn has_at(&self, file: FileKey, now: Instant) -> bool {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        match entries.get(&file) {
            Some(expiry) if now < *expiry => true,
            Some(_) => {
                entries.remove(&file);
                false
            }
            None => false,
        }
    }

    fn issue_at(&self, file: FileKey, now: Instant) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.retain(|_, expiry| now < *expiry);
        // A busy server stays bounded. Recently preloaded files retain the
        // new grant; the oldest expiry is displaced only when the map is full.
        if entries.len() >= MAX_GRANTS
            && !entries.contains_key(&file)
            && let Some(oldest) = entries
                .iter()
                .min_by_key(|(_, expiry)| **expiry)
                .map(|(key, _)| *key)
        {
            entries.remove(&oldest);
        }
        entries.insert(file, now + TTL);
    }
}

fn protected_response(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("private, no-store"),
    );
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        axum::http::HeaderValue::from_static("no-referrer"),
    );
    response
}

pub(crate) async fn namespace_guard(
    State(grants): State<PlayerGrants>,
    mut req: Request,
    next: Next,
) -> Response {
    // The Router strips its mount point. Use the original URI, never a
    // caller-controlled forwarding header. The secret is a raw hex segment
    // (not percent-encoded), so there are no alternate namespace spellings.
    let uri = req
        .extensions()
        .get::<OriginalUri>()
        .map_or(req.uri(), |original| &original.0);
    let Some(rest) = grants.local_path(uri.path()) else {
        return protected_response(StatusCode::NOT_FOUND.into_response());
    };
    let stream = rest == "stream" || rest.starts_with("stream/");
    let parsed = if stream {
        torrserver::parse_query(uri.query()).ok()
    } else {
        None
    };
    let method = req.method().clone();

    let mut issue = None;
    if let Some(query) = parsed {
        let target = (query.info_hash, query.file);
        if matches!(method, Method::GET | Method::HEAD)
            && query.mode == Mode::Play
            && !req.headers().contains_key(header::AUTHORIZATION)
            && grants.has_at(target, Instant::now())
        {
            // No other mode, route, or method can acquire the bypass marker.
            req.extensions_mut().insert(AuthorizedPlay);
        } else if method == Method::GET
            && query.mode == Mode::Preload
            && req.headers().contains_key(header::AUTHORIZATION)
        {
            // require_compat must authenticate this request. A forbidden or
            // failed preload cannot issue a grant, and HEAD cannot issue one.
            issue = Some(target);
        }
    }

    let response = next.run(req).await;
    if response.status() == StatusCode::OK
        && let Some(file) = issue
    {
        grants.issue_at(file, Instant::now());
    }
    protected_response(response)
}

/// Mount the private player namespace. A dynamic segment is intentional so no
/// Axum matched-route template can contain the configured key.
pub(crate) fn with_torrserver_player(
    router: Router,
    routes: Router,
    native: Arc<dyn Authenticator>,
    config: TorrServerAuth,
    grants: PlayerGrants,
) -> Router {
    let gate = Gate::new(config, native.as_ref());
    let private = Router::new()
        .nest("/torrserver/p/{player}", routes)
        .route(
            "/torrserver/p/{player}/",
            get(|| async { "Seedpipe TorrServer-compatible API" }),
        )
        .route_layer(middleware::from_fn_with_state(gate, require_compat))
        .route_layer(middleware::from_fn_with_state(grants, namespace_guard));
    router.merge(private)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    const KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const HASH: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn bounded_and_expiring_per_file_grants() {
        let grants = PlayerGrants::new(KEY).unwrap();
        assert!(PlayerGrants::new("not-a-random-key").is_err());
        assert_eq!(
            grants.local_path(&format!("{PREFIX}{KEY}/stream/file")),
            Some("stream/file")
        );
        assert!(
            grants
                .local_path(&format!("{PREFIX}wrong/stream/file"))
                .is_none()
        );
        let hash: Id20 = HASH.parse().unwrap();
        let now = Instant::now();
        grants.issue_at((hash, 0), now);
        assert!(grants.has_at((hash, 0), now + TTL - Duration::from_secs(1)));
        assert!(!grants.has_at((hash, 0), now + TTL)); // no extension by reads
        assert!(!grants.has_at((hash, 1), now));
        for file in 0..=u32::try_from(MAX_GRANTS).unwrap() {
            grants.issue_at((hash, file), now + Duration::from_secs(u64::from(file)));
        }
        assert_eq!(grants.entries.lock().unwrap().len(), MAX_GRANTS);
        assert!(!grants.has_at((hash, 0), now + Duration::from_secs(1024)));
    }

    /// Exact URL shape of Lampa's stock Torserver.stream call: a successful
    /// authenticated preload followed by the same link/index with &play.
    #[tokio::test]
    async fn stock_player_url_requires_authenticated_preload_and_never_grants_control() {
        let grants = PlayerGrants::new(KEY).unwrap();
        let config = TorrServerAuth::new("lampa", "secret").unwrap();
        let native = crate::TokenAuth::new("native");
        let gate = Gate::new(config, &native);
        let app = Router::new()
            .nest(
                "/torrserver/p/{player}",
                Router::new()
                    .route("/stream/{*name}", get(|| async { "test media" }))
                    .route("/settings", get(|| async { "control" }))
                    .route("/torrents", axum::routing::post(|| async { "control" })),
            )
            .route_layer(middleware::from_fn_with_state(gate, require_compat))
            .route_layer(middleware::from_fn_with_state(grants, namespace_guard));
        let stream = format!("{PREFIX}{KEY}/stream/Example%20File.mp4?link={HASH}&index=1");
        let call = |method: Method, path: String, auth: bool, secure: bool, cross_site: bool| {
            let app = app.clone();
            async move {
                let mut req = Request::builder()
                    .method(method)
                    .uri(path)
                    .extension(crate::playlist::Scheme(if secure {
                        "https"
                    } else {
                        "http"
                    }))
                    .extension(crate::auth::LoopbackPeer(false));
                if auth {
                    req = req.header(header::AUTHORIZATION, "Basic bGFtcGE6c2VjcmV0");
                }
                if cross_site {
                    req = req.header("sec-fetch-site", "cross-site");
                }
                app.oneshot(req.body(Body::empty()).unwrap())
                    .await
                    .unwrap()
                    .status()
            }
        };
        let request = |flag: &str| format!("{stream}&{flag}");
        assert_eq!(
            call(Method::GET, request("play"), false, true, false).await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            call(Method::GET, request("preload"), false, true, false).await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            call(Method::GET, request("preload"), true, false, false).await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call(Method::GET, request("play"), false, true, false).await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            call(Method::GET, request("preload"), true, true, false).await,
            StatusCode::OK
        );
        assert_eq!(
            call(Method::GET, request("play"), false, true, false).await,
            StatusCode::OK
        );
        assert_eq!(
            call(Method::HEAD, request("play"), false, true, false).await,
            StatusCode::OK
        );
        assert_eq!(
            call(Method::GET, request("play"), false, false, false).await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call(Method::GET, request("play"), false, true, true).await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call(Method::GET, request("stat"), false, true, false).await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            call(Method::GET, request("play&preload"), false, true, false).await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            call(
                Method::GET,
                request("play").replace("index=1", "index=2"),
                false,
                true,
                false
            )
            .await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            call(
                Method::GET,
                request("play").replace(KEY, &"1".repeat(64)),
                false,
                true,
                false
            )
            .await,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            call(
                Method::GET,
                format!("{PREFIX}{KEY}/settings"),
                false,
                true,
                false
            )
            .await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            call(
                Method::POST,
                format!("{PREFIX}{KEY}/torrents"),
                false,
                true,
                false
            )
            .await,
            StatusCode::UNAUTHORIZED
        );
    }
}
