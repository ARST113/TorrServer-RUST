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
    let req = Request::from_parts(parts, body);
    let mut res = if scoped_play {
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
    let routes = crate::torrserver::routes(engine, native.clone(), config.2.clone());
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
