//! An opt-in, separate Basic credential for standard TorrServer clients.
//! Never exchange this password for an administrator token or accept it on
//! the native API. Use TLS, or a connection seen by the listener as loopback.

use std::{env, sync::Arc};

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header, request::Parts},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use seedpipe_engine::{Engine, MetaStore};

use crate::{
    Authenticator, TokenAuth, auth,
    problem::Problem,
    torrserver_cards::Cards,
    torrserver_player::{AuthorizedPlay, PlayerGrants, with_torrserver_player},
};

/// Credentials for the opt-in TorrServer compatibility namespace.
#[derive(Clone)]
pub struct TorrServerAuth(Arc<BasicCredential>, Option<PlayerGrants>, Cards);

struct BasicCredential(TokenAuth);

impl Authenticator for BasicCredential {
    fn allow(&self, req: &Parts) -> bool {
        req.headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().split_once([' ', '\t']))
            .is_some_and(|(scheme, encoded)| {
                scheme.eq_ignore_ascii_case("Basic") && self.0.matches(encoded.trim().as_bytes())
            })
    }

    fn playback_query(
        &self,
        hash: seedpipe_wire::Id20,
        file: Option<seedpipe_types::FileIdx>,
        ttl_secs: u64,
    ) -> Result<Option<String>, &'static str> {
        if file.is_none() {
            return Err("compatibility playback permits one file only");
        }
        self.0.playback_query(hash, file, ttl_secs)
    }

    fn validate_playback(&self, req: &Parts, credential: &str) -> bool {
        if !matches!(
            req.method,
            axum::http::Method::GET | axum::http::Method::HEAD
        ) {
            return false;
        }
        let uri = req
            .extensions
            .get::<axum::extract::OriginalUri>()
            .map_or(&req.uri, |original| &original.0);
        let Some((hash, file)) = crate::torrserver::play_target(uri) else {
            return false;
        };
        // Require an explicit canonical file scope, never a library-wide or
        // playlist token. The native TokenAuth validator sees only the
        // unambiguous canonical target selected by our own path parser.
        if credential.split('.').nth(1) != Some(file.to_string().as_str()) {
            return false;
        }
        let Ok(request) = axum::http::Request::builder()
            .method(req.method.clone())
            .uri(format!("/stream/{}/{file}", hash.as_string()))
            .body(())
        else {
            return false;
        };
        self.0
            .validate_playback(&request.into_parts().0, credential)
    }

    fn guess_throttle(&self) -> Option<&auth::LoginThrottle> {
        self.0.guess_throttle()
    }
}

impl TorrServerAuth {
    /// RFC 7617 login/password (UTF-8). Empty or unrepresentable credentials
    /// are rejected; the username cannot contain the colon field delimiter.
    pub fn new(user: &str, password: &str) -> Result<Self, String> {
        if user.is_empty()
            || password.is_empty()
            || user.contains(':')
            || user.chars().chain(password.chars()).any(char::is_control)
            || user.len().saturating_add(password.len()) > 1024
        {
            return Err("invalid TorrServer username or password".to_owned());
        }
        let encoded = STANDARD.encode(format!("{user}:{password}"));
        Ok(Self(
            Arc::new(BasicCredential(TokenAuth::new(encoded))),
            None,
            Cards::default(),
        ))
    }

    /// Attach the optional independent playback-namespace key (64 lowercase
    /// hexadecimal characters). It cannot authenticate management requests.
    pub fn with_player_key(mut self, key: &str) -> Result<Self, String> {
        self.1 = Some(PlayerGrants::new(key)?);
        Ok(self)
    }

    /// Reuse the daemon's metadata store for optional TorrServer client card
    /// details. The native engine's torrent records remain untouched.
    pub fn with_card_store(mut self, store: Option<Arc<dyn MetaStore>>) -> Self {
        self.2 = Cards::new(store);
        self
    }

    /// Both environment variables must be present and nonempty, or both
    /// absent. Unlike a CLI argument, the secret does not enter argv.
    pub fn from_env() -> Result<Option<Self>, String> {
        let user = env::var("SEEDPIPE_TORRSERVER_USER");
        let password = env::var("SEEDPIPE_TORRSERVER_PASSWORD");
        let grants = PlayerGrants::from_env()?;
        match (user, password) {
            (Err(env::VarError::NotPresent), Err(env::VarError::NotPresent))
                if grants.is_none() =>
            {
                Ok(None)
            }
            (Ok(user), Ok(password)) => {
                let mut config = Self::new(&user, &password)?;
                config.1 = grants;
                Ok(Some(config))
            }
            _ => {
                Err("set both SEEDPIPE_TORRSERVER_USER and SEEDPIPE_TORRSERVER_PASSWORD".to_owned())
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct Gate {
    basic: Arc<dyn Authenticator>,
    // Remote control is already a native token-enabled service, or not.
    remote_enabled: bool,
}

impl Gate {
    pub(crate) fn new(config: TorrServerAuth, native: &dyn Authenticator) -> Self {
        Self {
            basic: config.0,
            remote_enabled: !native.open(),
        }
    }
}

pub(crate) async fn require_compat(State(gate): State<Gate>, req: Request, next: Next) -> Response {
    let (parts, body) = req.into_parts();
    let local = auth::loopback_peer(&parts);
    let tls = parts
        .extensions
        .get::<crate::playlist::Scheme>()
        .is_some_and(|scheme| scheme.0 == "https");
    if auth::remote_on_local_control(&parts) || !local && !gate.remote_enabled {
        return auth::LOCAL_CONTROL_ONLY.into_response();
    }
    if !local && !tls {
        return Problem::new(
            StatusCode::FORBIDDEN,
            "https-required",
            "TorrServer credentials require HTTPS or a loopback connection",
        )
        .into_response();
    }
    // A browser can cache a Basic credential and send it without the page
    // knowing it. Only explicitly named (not wildcard) CORS origins are
    // trusted; unlike the native API, even a GET may start a peer download.
    if auth::cross_site(&parts.headers)
        && parts
            .extensions
            .get::<crate::cors::AllowedOrigin>()
            .is_none()
    {
        return Problem::new(
            StatusCode::FORBIDDEN,
            "cross-site-request",
            "TorrServer requests require the configured origin",
        )
        .into_response();
    }
    // AuthorizedPlay is a private extension issued only by the optional
    // player namespace after an authenticated preload for this exact file.
    // It never bypasses the transport/local-control/CORS restrictions above.
    let scoped_play = parts.extensions.get::<AuthorizedPlay>().is_some()
        && matches!(
            parts.method,
            axum::http::Method::GET | axum::http::Method::HEAD
        );
    // Signed compatibility links are minted by Basic-authenticated file
    // listings and authorize only this new exact GET/HEAD media path. An
    // explicit invalid header is not rescued by a token in the URL.
    let original_uri = parts
        .extensions
        .get::<axum::extract::OriginalUri>()
        .map_or(&parts.uri, |original| &original.0);
    let no_header = !parts.headers.contains_key(header::AUTHORIZATION)
        && !parts.headers.contains_key("x-seedpipe-token");
    let signed_play = no_header
        && original_uri
            .query()
            .and_then(|query| query.strip_prefix("playback="))
            .is_some_and(|credential| {
                !credential.contains('&') && gate.basic.validate_playback(&parts, credential)
            });
    let req = Request::from_parts(parts, body);
    let mut res = if (scoped_play && no_header) || signed_play {
        next.run(req).await
    } else {
        auth::require(State(gate.basic), req, next).await
    };
    if res.status() == StatusCode::UNAUTHORIZED {
        res.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Basic realm=\"Seedpipe TorrServer\", charset=\"UTF-8\""),
        );
    }
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store, no-transform"),
    );
    res.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    res
}

/// Mount the compatibility endpoints at /torrserver; no changes to the native
/// API or the web console's root. The native authenticator only issues native
/// file-playback links. It is never swapped for Basic on native routes.
pub fn with_torrserver(
    router: Router,
    engine: Engine,
    native: Arc<dyn Authenticator>,
    config: TorrServerAuth,
) -> Router {
    let routes =
        crate::torrserver::routes(engine, native.clone(), config.0.clone(), config.2.clone());
    let gate = Gate::new(config.clone(), native.as_ref());
    let compat = Router::new()
        .nest("/torrserver", routes.clone())
        .route(
            "/torrserver/",
            get(|| async { "Seedpipe TorrServer-compatible API" }),
        )
        .route_layer(middleware::from_fn_with_state(gate, require_compat));
    let router = router.merge(compat);
    match config.1.clone() {
        Some(grants) => with_torrserver_player(router, routes, native, config, grants),
        None => router,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    #[test]
    fn credentials_are_separate_and_validated() {
        assert!(TorrServerAuth::new("", "pass").is_err());
        assert!(TorrServerAuth::new("user", "").is_err());
        assert!(TorrServerAuth::new("user:other", "pass").is_err());
        assert!(TorrServerAuth::new("user", "bad\r\n").is_err());
        let config = TorrServerAuth::new("lampa", "pass:word").unwrap();
        let credential = format!("Basic {}", STANDARD.encode("lampa:pass:word"));
        let (parts, _) = Request::builder()
            .header(header::AUTHORIZATION, credential)
            .body(())
            .unwrap()
            .into_parts();
        assert!(config.0.allow(&parts));
        assert!(!TokenAuth::new("lampa:pass:word").allow(&parts));
    }

    #[tokio::test]
    async fn basic_signed_playback_links_are_file_scoped_and_do_not_authorize_control() {
        let config = TorrServerAuth::new("lampa", "secret").unwrap();
        let native = TokenAuth::new("native");
        let hash: seedpipe_wire::Id20 = "0123456789abcdef0123456789abcdef01234567".parse().unwrap();
        let query = config
            .0
            .playback_query(hash, Some(seedpipe_types::FileIdx(0)), 60)
            .unwrap()
            .unwrap();
        let native_query = native
            .playback_query(hash, Some(seedpipe_types::FileIdx(0)), 60)
            .unwrap()
            .unwrap();
        let expiring = config
            .0
            .playback_query(hash, Some(seedpipe_types::FileIdx(0)), 1)
            .unwrap()
            .unwrap();
        assert!(config.0.playback_query(hash, None, 60).is_err());
        let hash = hash.as_string();
        let bare = format!("/torrserver/play/{hash}/1");
        let path = format!("{bare}?{query}");
        let wrong_hash = format!("/torrserver/play/{}/1?{query}", "a".repeat(40));
        let native_signed = format!("{bare}?{native_query}");
        let normalized_alias = format!("/torrserver/play/{hash}/01?{query}");

        let wrong_file = format!("/torrserver/play/{hash}/2?{query}");
        let invalid = format!("/torrserver/play/{hash}/1?{query}&playback=extra");
        let expiring = format!("{bare}?{expiring}");
        let control = format!("/torrserver/torrents?{query}");
        let routes = Router::new()
            .route("/play/{hash}/{id}", get(|| async { "media" }))
            .route("/torrents", get(|| async { "control" }));
        let app =
            Router::new()
                .nest("/torrserver", routes)
                .route_layer(middleware::from_fn_with_state(
                    Gate::new(config, &native),
                    require_compat,
                ));
        let make = |raw: &str, method: axum::http::Method, secure, credential: Option<&str>| {
            let mut req = Request::builder()
                .uri(raw)
                .method(method)
                .extension(crate::playlist::Scheme(if secure {
                    "https"
                } else {
                    "http"
                }))
                .extension(auth::LoopbackPeer(false));
            if let Some(auth) = credential {
                req = req.header(header::AUTHORIZATION, auth);
            }
            req.body(Body::empty()).unwrap()
        };
        use axum::http::Method;
        for method in [Method::GET, Method::HEAD] {
            assert_eq!(
                app.clone()
                    .oneshot(make(&path, method, true, None))
                    .await
                    .unwrap()
                    .status(),
                StatusCode::OK
            );
        }
        assert_eq!(
            app.clone()
                .oneshot(make(
                    &bare,
                    Method::GET,
                    true,
                    Some("Basic bGFtcGE6c2VjcmV0")
                ))
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        for uri in [
            &wrong_file,
            &invalid,
            &control,
            &wrong_hash,
            &native_signed,
            &normalized_alias,
            &bare,
        ] {
            assert_eq!(
                app.clone()
                    .oneshot(make(uri, Method::GET, true, None))
                    .await
                    .unwrap()
                    .status(),
                StatusCode::UNAUTHORIZED
            );
        }
        // A genuine signature with a short real lifetime must stop working,
        // not just a forged token with a changed timestamp.
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        assert_eq!(
            app.clone()
                .oneshot(make(&expiring, Method::GET, true, None))
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            app.clone()
                .oneshot(make(
                    &path,
                    Method::GET,
                    true,
                    Some("Basic bm90OmNvcnJlY3Q=")
                ))
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            app.clone()
                .oneshot(make(&path, Method::GET, false, None))
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            crate::local_control(app)
                .oneshot(make(&path, Method::GET, true, None))
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
    }

    #[tokio::test]
    async fn transport_and_browser_guards() {
        let config = TorrServerAuth::new("lampa", "secret").unwrap();
        let app = Router::new()
            .route("/", get(|| async { "ok" }))
            .route_layer(middleware::from_fn_with_state(
                Gate {
                    basic: config.0,
                    remote_enabled: true,
                },
                require_compat,
            ));
        let req = |secure, loopback, credential: bool, cross_site: bool| {
            let mut req = Request::builder()
                .uri("/")
                .extension(crate::playlist::Scheme(if secure {
                    "https"
                } else {
                    "http"
                }))
                .extension(auth::LoopbackPeer(loopback));
            if credential {
                req = req.header(header::AUTHORIZATION, "Basic bGFtcGE6c2VjcmV0");
            }
            if cross_site {
                req = req.header("sec-fetch-site", "cross-site");
            }
            req.body(Body::empty()).unwrap()
        };
        let res = app
            .clone()
            .oneshot(req(true, false, false, false))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        assert!(
            res.headers()[header::WWW_AUTHENTICATE]
                .to_str()
                .unwrap()
                .starts_with("Basic ")
        );
        for (secure, local, cross_site, want) in [
            (false, false, false, StatusCode::FORBIDDEN),
            (true, false, false, StatusCode::OK),
            (false, true, false, StatusCode::OK),
            (true, false, true, StatusCode::FORBIDDEN),
        ] {
            let res = app
                .clone()
                .oneshot(req(secure, local, true, cross_site))
                .await
                .unwrap();
            assert_eq!(res.status(), want);
        }
        let res = crate::local_control(app.clone())
            .oneshot(req(true, false, true, false))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
        let mut spoofed = req(false, false, true, false);
        spoofed
            .headers_mut()
            .insert("x-forwarded-proto", HeaderValue::from_static("https"));
        assert_eq!(
            app.clone().oneshot(spoofed).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        let remote_disabled = Router::new()
            .route("/", get(|| async { "ok" }))
            .route_layer(middleware::from_fn_with_state(
                Gate::new(
                    TorrServerAuth::new("lampa", "secret").unwrap(),
                    &crate::NoAuth,
                ),
                require_compat,
            ));
        assert_eq!(
            remote_disabled
                .oneshot(req(true, false, true, false))
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        let unknown_transport = Request::builder()
            .uri("/")
            .header(header::AUTHORIZATION, "Basic bGFtcGE6c2VjcmV0")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.clone()
                .oneshot(unknown_transport)
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        let mut allowed = req(true, false, true, true);
        allowed.extensions_mut().insert(crate::cors::AllowedOrigin);
        assert_eq!(app.oneshot(allowed).await.unwrap().status(), StatusCode::OK);
    }
}
