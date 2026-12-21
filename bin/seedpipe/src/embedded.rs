//! Local HTTP server owned by the Android service.

use std::{path::Path, sync::Arc, time::Duration};

use seedpipe_engine::{
    CACHE_MIB_RANGE, Engine, EngineConfig, EngineSettings, Locked, MetaStore, PEERS_RANGE,
};
use seedpipe_httpd::{
    AccessRequests, Authenticator, NetworkAccess, SaveError, SettingsService, TokenAuth,
    router_with, serve_router, with_host_metrics, with_profile,
};
use seedpipe_persist_redb::RedbStore;

use crate::host::{cache_limit, peer_limit, playback_secret};
use tokio::{
    net::TcpListener,
    runtime::{Builder, Runtime},
    sync::oneshot,
    task::JoinHandle,
};

/// What the TV serves besides the API and playback (TV Settings > Phone and
/// service). Fixed for a server's life, like the token: changing them starts a
/// new server, and an in-place restart keeps them.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Surfaces {
    /// The phone/browser console at `/ui` (on by default; builds without the
    /// console never serve it).
    pub(crate) web_console: bool,
    /// Management API from the LAN with the token in a header (off by default):
    /// the router is not wrapped in `local_control`.
    pub(crate) lan_control: bool,
    /// CORS for every origin on the API and playback (off by default), so web
    /// apps such as Lampa, on this TV or (with `lan_control`) another device,
    /// can read answers. The token is always set here, so a page still needs
    /// it in a header; the console never answers other origins.
    pub(crate) web_apps: bool,
    /// The DLNA media server for smart TVs (off by default; builds without the
    /// `dlna` feature never serve it): SSDP discovery on the LAN and the
    /// read-only `/dlna/` routes, which answer LAN peers without the token.
    pub(crate) dlna: bool,
}

impl Default for Surfaces {
    fn default() -> Self {
        Self {
            web_console: true,
            lan_control: false,
            web_apps: false,
            dlna: false,
        }
    }
}

impl Surfaces {
    /// The access requests of a server with these surfaces: allowing one turns
    /// `web_apps` and, for an app on another device, `lan_control` on at once.
    /// Kept across in-place restarts, so what was allowed stays on until a
    /// fresh start names the surfaces again.
    pub(crate) fn access(self, token: &str) -> Arc<AccessRequests> {
        Arc::new(AccessRequests::opening(
            token,
            self.web_apps,
            self.lan_control,
        ))
    }

    /// Where the listener binds: every interface while something is offered to
    /// other devices (the console, LAN control or DLNA), else loopback only, so
    /// with all off nothing on the network can even connect (playback stays on
    /// the TV).
    fn listen_ip(self) -> std::net::IpAddr {
        if (cfg!(feature = "web-ui") && self.web_console)
            || self.lan_control
            || (cfg!(feature = "dlna") && self.dlna)
        {
            std::net::Ipv4Addr::UNSPECIFIED.into()
        } else {
            std::net::Ipv4Addr::LOCALHOST.into()
        }
    }
}

pub(crate) struct Server {
    port: u16,
    stop: oneshot::Sender<()>,
    runtime: Runtime,
    task: JoinHandle<()>,
    store: Arc<dyn MetaStore>,
    engine: Engine,
    /// The saved engine settings, shared with the console and the API.
    settings: Arc<SettingsService>,
    /// DLNA discovery while it runs; dropping it sends `ssdp:byebye`.
    #[cfg(feature = "dlna")]
    ssdp: Option<seedpipe_httpd::Ssdp>,
}

/// How long [`Server::stop`] waits for each step: the engine to shut down,
/// the runtime's blocking work, and the last store handle.
const STOP_WAIT: Duration = Duration::from_secs(5);

/// Whether a start failed only because the store is still open (a server
/// stopping in this process, or another seedpipe): worth retrying shortly.
pub(crate) fn store_in_use(error: &str) -> bool {
    let prefix = seedpipe_persist_redb::OpenError::InUse(std::path::PathBuf::new()).to_string();
    error.starts_with(prefix.trim_end())
}

impl Server {
    /// `saved`: apply engine settings saved from the console. A caller retries
    /// with `false` if they keep the engine from starting (say, a taken port).
    /// `restart` lets the console restart the engine in place.
    #[cfg(test)]
    pub(crate) fn start(
        directory: &Path,
        token: &str,
        port: u16,
        saved: bool,
        restart: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<Self, String> {
        Self::start_on(
            directory,
            token,
            &[port],
            saved,
            Surfaces::default(),
            &Surfaces::default().access(token),
            "",
            restart,
        )
    }

    /// As [`Server::start`], listening on the first of `ports` it can bind, so
    /// another app holding the usual port does not keep Seedpipe from starting.
    /// `device_name` is what TVs list the DLNA server as (with `surfaces.dlna`).
    /// `access` holds the token's access requests and which surfaces they
    /// have opened since ([`Surfaces::access`]).
    #[cfg_attr(not(feature = "dlna"), allow(unused_variables))]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_on(
        directory: &Path,
        token: &str,
        ports: &[u16],
        saved: bool,
        surfaces: Surfaces,
        access: &Arc<AccessRequests>,
        device_name: &str,
        restart: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<Self, String> {
        if token.is_empty() {
            return Err("management token must be nonempty".into());
        }
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        let (port, stop, task, store, engine, settings, ssdp) = runtime.block_on(async {
            // All interfaces while the web console, LAN control or DLNA is on: the
            // console is reachable from the LAN (token or pairing-code sign-in);
            // the REST API stays loopback-only via `local_control` unless
            // `surfaces.lan_control`. Loopback only otherwise.
            let ip = surfaces.listen_ip();
            let mut bound = Err(format!("cannot listen on {ip}: no port among {ports:?}"));
            for &port in ports {
                match TcpListener::bind((ip, port)).await {
                    Ok(listener) => {
                        bound = Ok(listener);
                        break;
                    }
                    Err(error) => {
                        bound = Err(format!("cannot listen on {ip}:{port}: {error}"));
                    }
                }
            }
            let listener = bound?;
            let port = listener
                .local_addr()
                .map_err(|error| error.to_string())?
                .port();
            let (store, _) = RedbStore::open_or_reset(&directory.join("seedpipe.redb"), 1 << 20)
                .map_err(|error| error.to_string())?;
            let store: Arc<dyn MetaStore> = Arc::new(store);
            // A stored secret keeps playback links valid when Android restarts
            // the service; a new token still invalidates them.
            let secret = playback_secret(store.as_ref())?;
            let mut config = EngineConfig::tv();
            // TVs often keep a 1024 descriptor limit; the daemon's peer cap applies.
            config.peer_target = peer_limit(config.peer_target);
            let defaults = config.clone();
            if saved {
                match EngineSettings::load(store.as_ref()) {
                    Ok(settings) => settings.apply(&mut config, Locked::default()),
                    Err(error) => tracing::warn!(%error, "ignoring saved engine settings"),
                }
                config.peer_target = peer_limit(config.peer_target);
                // A cache the device cannot hold would get the app killed at
                // every start, since saved settings are applied again.
                if let Some(cap) = cache_limit()
                    && config.cache_bytes > cap
                {
                    tracing::warn!(
                        saved = config.cache_bytes,
                        cap,
                        "saved cache exceeds this device's memory share"
                    );
                    config.cache_bytes = cap;
                }
            }
            // The update check lives as long as this server's runtime; a
            // restart starts it afresh with the saved setting.
            // Turning the check off holds even when the other saved settings
            // are not applied (a start with defaults after they failed).
            if let Some(check) = EngineSettings::saved_update_check(store.as_ref()) {
                config.update_check = check;
            }
            if let Some(public) = EngineSettings::saved_public_trackers(store.as_ref()) {
                config.public_trackers = public;
            }
            let update = seedpipe_httpd::update::UpdateCheck::new(config.update_check);
            match seedpipe_httpd::update::client(&config) {
                Ok(client) => drop(update.spawn(client)),
                Err(error) => {
                    tracing::warn!(%error, "no update check");
                    update.unavailable(format!(
                        "cannot send HTTP over the configured network path: {error}"
                    ));
                }
            }
            let engine = Engine::start_with_store(config, store.clone()).await;
            if let Err(error) = engine.restore().await {
                engine.shutdown().await;
                return Err(error.to_string());
            }
            let auth: Arc<dyn Authenticator> =
                Arc::new(TokenAuth::with_playback_secret(token, &secret));
            let access_auth = auth.clone();
            let network = NetworkAccess::new(store.clone());
            let settings = Arc::new(
                SettingsService::new(Some(store.clone()), defaults, Locked::default(), restart)
                    .with_peer_cap(peer_limit(usize::MAX))
                    .with_cache_cap(cache_limit().unwrap_or(u64::MAX))
                    .with_update_check(update.clone()),
            );
            let saved_settings = settings.clone();
            let router = seedpipe_httpd::with_settings_api(
                router_with(engine.clone(), auth.clone()),
                engine.clone(),
                auth.clone(),
                settings.clone(),
            );
            let router = seedpipe_httpd::with_network_access_api(
                router,
                Arc::downgrade(&network),
                auth.clone(),
            );
            #[cfg(not(feature = "web-ui"))]
            let _ = (settings, auth);
            #[cfg(feature = "web-ui")]
            let router = if surfaces.web_console {
                // One-time codes for the Phone panel's QR code, so it never
                // shows the token: the app issues one over loopback (`POST
                // /api/v1/pairing`) and a phone redeems it at `/ui/pair`. Only
                // with the console: the app offers no code without it.
                let pairing = Arc::new(seedpipe_httpd::Pairing::new(token));
                let router =
                    seedpipe_httpd::with_pairing_api(router, auth.clone(), pairing.clone());
                match seedpipe_httpd::with_web_ui(
                    router,
                    engine.clone(),
                    auth,
                    seedpipe_httpd::WebUiOptions {
                        #[cfg(not(target_os = "android"))]
                        hls: None,
                        token_required: true,
                        playback_origin: None,
                        store: Some(store.clone()),
                        lan: true,
                        engine_settings: Some(settings),
                        playback_hosts: None,
                        pairing: Some(pairing),
                        access: Some(access.clone()),
                        local_name: None,
                        session_secret: None,
                        http_port: None,
                        update: Some(update.clone()),
                        network_access: Some(Arc::downgrade(&network)),
                    },
                )
                .await
                {
                    Ok(router) => router,
                    Err(error) => {
                        engine.shutdown().await;
                        return Err(error.to_string());
                    }
                }
            } else {
                router
            };
            let router = with_host_metrics(
                seedpipe_httpd::with_update_check(with_profile(router, "tv"), update.clone()),
                crate::host::sampler(Some(directory.to_path_buf())),
            );
            network.start(router.clone()).await;
            // Not on the HTTPS listener above: its origins are listed by hand.
            let router = seedpipe_httpd::with_access_requests(router, access_auth, access.clone());
            // Control from network and Web apps, as they are now: allowing an
            // access request turns them on without a restart. The token is
            // always set here, so LAN control is the token alone, and web apps
            // send it in a header, so CORS for every origin admits no page
            // that lacks it.
            let router = seedpipe_httpd::with_opening_surfaces(router, access.clone());
            // Last, after CORS: no web page may read the DLNA answers.
            #[cfg(feature = "dlna")]
            let dlna = if surfaces.dlna {
                start_dlna(device_name, &secret, port)
            } else {
                None
            };
            #[cfg(feature = "dlna")]
            let (router, ssdp) = match dlna {
                Some((server, ssdp)) => (
                    seedpipe_httpd::with_dlna(router, engine.clone(), server),
                    Some(ssdp),
                ),
                None => (router, None),
            };
            #[cfg(not(feature = "dlna"))]
            let ssdp = ();
            let handle = engine.clone();
            let (stop, mut requested) = oneshot::channel();
            let task = tokio::spawn(async move {
                let (close_listener, closed) = oneshot::channel();
                let serve = serve_router(router, listener, async {
                    let _ = closed.await;
                });
                tokio::pin!(serve);
                tokio::select! {
                    _ = &mut requested => {
                        let _ = close_listener.send(());
                        tokio::join!(engine.shutdown(), network.stop(), &mut serve).2
                    }
                    result = &mut serve => {
                        tokio::join!(engine.shutdown(), network.stop());
                        result
                    }
                }
                .unwrap_or_else(|error| tracing::warn!(%error, "embedded HTTP listener stopped"));
            });
            Ok((port, stop, task, store, handle, saved_settings, ssdp))
        })?;
        #[cfg(not(feature = "dlna"))]
        let () = ssdp;
        Ok(Self {
            port,
            stop,
            runtime,
            task,
            store,
            engine,
            settings,
            #[cfg(feature = "dlna")]
            ssdp,
        })
    }

    /// The DLNA device description URL SSDP advertises, while DLNA runs.
    #[cfg(all(test, feature = "dlna"))]
    fn dlna_location(&self) -> Option<String> {
        self.ssdp.as_ref().and_then(seedpipe_httpd::Ssdp::location)
    }

    pub(crate) fn port(&self) -> u16 {
        self.port
    }

    /// `{"saved": …, "defaults": …, "running": …}`, each in the shape of
    /// [`EngineSettings`] (MiB, seconds), for the TV app's Settings screen, plus
    /// `limits`: the most this device allows of `cache_mib` and `peers`, which a
    /// start clamps saved values to; `bt_port_error`: why the peer port could
    /// not be bound, or null, and `bt_port_failed`: the port it could not bind,
    /// or null. The engine then listens on the free port `running.bt_port`
    /// instead, or on none (0).
    pub(crate) fn settings_json(&self) -> String {
        let most = self.settings.next_config(&EngineSettings {
            cache_mib: Some(*CACHE_MIB_RANGE.end()),
            peers: Some(*PEERS_RANGE.end()),
            ..EngineSettings::default()
        });
        let most = EngineSettings::of(&most, None);
        serde_json::json!({
            "saved": self.settings.saved_blocking(),
            "defaults": EngineSettings::of(self.settings.defaults(), None),
            "running": self.settings.running(&self.engine),
            "limits": { "cache_mib": most.cache_mib, "peers": most.peers },
            "bt_port_error": self.engine.listen_error(),
            "bt_port_failed": self
                .engine
                .listen_error()
                .and(self.engine.config().listen.map(|a| a.port())),
        })
        .to_string()
    }

    /// Validate and save the settings `json` names, in the shape of
    /// [`EngineSettings`]; null is the default. The others keep their saved
    /// value, which the console may have changed since the TV's screen read
    /// them. They apply as the console's do: at the next start, except the
    /// rate limits and the update check.
    pub(crate) fn save_settings(&self, json: &str) -> Result<(), String> {
        let invalid = |error: serde_json::Error| format!("invalid settings: {error}");
        let named: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(json).map_err(invalid)?;
        let new: EngineSettings = serde_json::from_str(json).map_err(invalid)?;
        self.settings
            .update_blocking(&self.engine, |saved| {
                saved.with(&new, |field| named.contains_key(field))
            })
            .map(drop)
            .map_err(|error| match error {
                SaveError::NoStore => "the settings cannot be saved".to_owned(),
                SaveError::Invalid(error) | SaveError::Store(error) => error,
            })
    }

    /// Give cache memory back under Android memory pressure (the service's
    /// `onTrimMemory`): evict `percent` (at most 100) of the cache's
    /// reservations, coldest verified pieces first. Pieces a reader protects (a
    /// stream's read-ahead) are never taken, so playback goes on; the freed
    /// slabs return to the OS at the pool's sweep a few seconds later. Returns
    /// the bytes released.
    pub(crate) fn trim(&self, percent: u32) -> u64 {
        let pool = self.engine.pool();
        let need = pool
            .stats()
            .used
            .saturating_mul(u64::from(percent.min(100)))
            / 100;
        if need == 0 {
            return 0;
        }
        let slabs = pool.evict_coldest(u32::try_from(need).unwrap_or(u32::MAX));
        let freed = u64::from(slabs) * u64::from(seedpipe_types::SLAB_LEN);
        tracing::info!(percent, freed, "cache trimmed under memory pressure");
        freed
    }

    /// What the TV app lets the cache burst use above the configured cache, in
    /// bytes, from the device's memory (`CacheBurst.java`); 0 shrinks it back
    /// at once. See [`seedpipe_engine::Engine::set_burst_allowance`].
    pub(crate) fn set_burst_allowance(&self, bytes: u64) {
        self.engine.set_burst_allowance(bytes);
    }

    /// Stop the listener and the engine, and wait for the store to close (up to
    /// about [`STOP_WAIT`] each for the engine, the runtime's blocking work and
    /// the last store handle; past that it warns and returns), so a fresh start
    /// can open it at once.
    pub(crate) fn stop(self) {
        let Self {
            stop,
            runtime,
            task,
            store,
            engine,
            settings,
            #[cfg(feature = "dlna")]
            ssdp,
            ..
        } = self;
        // TVs drop the server from their lists first (`ssdp:byebye`).
        #[cfg(feature = "dlna")]
        drop(ssdp);
        let _ = stop.send(());
        runtime.block_on(async {
            let _ = tokio::time::timeout(STOP_WAIT, task).await;
        });
        // The database closes with its last handle; tasks and blocking work on
        // this runtime (hashing, store writes) may still hold one.
        let open = Arc::downgrade(&store);
        drop((store, engine, settings));
        runtime.shutdown_timeout(STOP_WAIT);
        let deadline = std::time::Instant::now() + STOP_WAIT;
        while open.strong_count() > 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        if open.strong_count() > 0 {
            tracing::warn!("embedded server stopped with its store still open");
        }
    }
}

/// Start DLNA discovery for the listener on `port`, as `name` (`seedpipe on
/// <TV model>`), its identity and links kept across restarts with `secret`.
/// Discovery follows the TV's LAN address: it waits for one (Wi-Fi still
/// connecting) or for UDP port 1900, and moves when the address changes.
#[cfg(feature = "dlna")]
fn start_dlna(
    name: &str,
    secret: &[u8],
    port: u16,
) -> Option<(Arc<seedpipe_httpd::DlnaServer>, seedpipe_httpd::Ssdp)> {
    let name = if name.trim().is_empty() {
        "seedpipe"
    } else {
        name.trim()
    };
    let Some(server) = seedpipe_httpd::DlnaServer::new(name, Some(secret)) else {
        tracing::warn!("cannot start DLNA: no system randomness for its key");
        return None;
    };
    let server = Arc::new(server);
    let ssdp = seedpipe_httpd::start_ssdp(server.clone(), port, lan_ipv4);
    Some((server, ssdp))
}

/// The IPv4 address of the route out (no packet is sent; the target is a
/// documentation address, RFC 5737): Wi-Fi or Ethernet on a TV.
#[cfg(feature = "dlna")]
fn lan_ipv4() -> Option<std::net::Ipv4Addr> {
    let socket = std::net::UdpSocket::bind((std::net::Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket
        .connect((std::net::Ipv4Addr::new(192, 0, 2, 1), 9))
        .ok()?;
    match socket.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) if !ip.is_unspecified() && !ip.is_loopback() => Some(ip),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use super::*;
    use seedpipe_engine::CACHE_MIB_RANGE;

    fn secret(server: &Server) -> Vec<u8> {
        playback_secret(server.store.as_ref()).expect("playback secret")
    }

    #[test]
    fn playback_secret_survives_restart() {
        let directory = tempfile::tempdir().expect("temporary state directory");
        let server = Server::start(directory.path(), "test-token", 0, true, None).expect("start");
        let first = secret(&server);
        server.stop();
        let server = Server::start(directory.path(), "test-token", 0, true, None).expect("restart");
        assert_eq!(
            secret(&server),
            first,
            "links signed before the restart stay valid"
        );
        server.stop();
    }

    /// A fresh start right after `stop` (the TV's Web console, Control from network and
    /// New sign-in code) must find the store closed, even when work on the old
    /// runtime still held it as `stop` began, as a busy engine's blocking work does.
    #[test]
    fn stop_returns_once_the_store_is_closed() {
        let directory = tempfile::tempdir().expect("temporary state directory");
        let server = Server::start(directory.path(), "test-token", 0, true, None).expect("start");
        let held = server.store.clone();
        let (started, running) = std::sync::mpsc::channel();
        server.runtime.spawn_blocking(move || {
            let _ = started.send(());
            std::thread::sleep(Duration::from_millis(600));
            drop(held);
        });
        // Running, so shutdown cannot simply cancel it before it holds the store.
        running.recv().expect("the blocking holder started");
        server.stop();
        let again = Server::start(directory.path(), "test-token", 0, true, None)
            .expect("a start right after stop finds the store closed");
        again.stop();
    }

    /// `onTrimMemory` on an engine with nothing cached releases nothing and
    /// leaves the server serving.
    #[test]
    fn trim_on_an_empty_cache_frees_nothing_and_keeps_serving() {
        let directory = tempfile::tempdir().expect("temporary state directory");
        let server = Server::start(directory.path(), "test-token", 0, true, None).expect("start");
        assert_eq!(server.trim(100), 0);
        assert_eq!(server.trim(0), 0);
        let local = std::net::IpAddr::from([127, 0, 0, 1]);
        let bearer = [("authorization", "Bearer test-token")];
        assert_eq!(
            Probe::new().get(local, server.port(), "/api/v1/torrents", &bearer),
            (200, "[]".to_owned())
        );
        server.stop();
    }

    /// The TV profile bursts only once the app grants an allowance, and the
    /// app taking it back shrinks the limit to the configured cache at once.
    #[test]
    fn the_app_sets_the_burst_allowance() {
        let directory = tempfile::tempdir().expect("temporary state directory");
        let server = Server::start(directory.path(), "test-token", 0, true, None).expect("start");
        let burst = server.engine.burst_status();
        assert_eq!(
            (burst.allowance, burst.limit),
            (0, burst.base),
            "none at start"
        );
        server.set_burst_allowance(64 << 20);
        let burst = server.engine.burst_status();
        assert_eq!(burst.allowance, 64 << 20);
        assert_eq!(burst.limit, burst.max.min(burst.base + (64 << 20)));
        assert!(
            burst.limit > burst.base,
            "the TV profile has a burst to grow into"
        );
        server.set_burst_allowance(0);
        assert_eq!(server.engine.burst_status().limit, burst.base);
        server.stop();
    }

    #[test]
    fn store_in_use_is_recognised() {
        let in_use =
            seedpipe_persist_redb::OpenError::InUse("/data/seedpipe.redb".into()).to_string();
        assert!(store_in_use(&in_use), "{in_use}");
        assert!(!store_in_use(
            "cannot listen on 0.0.0.0:7373: address in use"
        ));
    }

    #[test]
    fn save_settings_enforces_host_limits() {
        let directory = tempfile::tempdir().expect("temporary state directory");
        let server = Server::start(directory.path(), "test-token", 0, true, None).expect("start");
        let ceiling = *CACHE_MIB_RANGE.end();
        let error = server
            .save_settings(&format!(r#"{{"cache_mib":{}}}"#, ceiling + 1))
            .expect_err("cache above the host ceiling");
        assert!(error.contains(&format!("{ceiling} MiB")), "{error}");
        server
            .save_settings(&format!(r#"{{"cache_mib":{ceiling}}}"#))
            .expect("cache at the ceiling");
        let view: serde_json::Value =
            serde_json::from_str(&server.settings_json()).expect("settings JSON");
        let peers = view["running"]["peers"].as_u64().expect("running peers");
        assert!(peers <= peer_limit(usize::MAX) as u64);
        assert!(
            view["bt_port_error"].is_null(),
            "an automatic port binds: {view}"
        );
        server.stop();
    }

    /// The TV's Settings screen sends only the fields it shows: saving there must
    /// not drop rate limits saved from the web console.
    #[test]
    fn tv_settings_keep_rate_limits_they_do_not_send() {
        let directory = tempfile::tempdir().expect("temporary state directory");
        let server = Server::start(directory.path(), "test-token", 0, true, None).expect("start");
        server
            .save_settings(r#"{"cache_mib":64,"download_limit_kib":512,"upload_limit_kib":64}"#)
            .expect("save limits");
        server
            .save_settings(r#"{"cache_mib":96,"peers":30}"#)
            .expect("save from the TV screen");
        let view: serde_json::Value =
            serde_json::from_str(&server.settings_json()).expect("settings JSON");
        assert_eq!(view["saved"]["cache_mib"], 96);
        assert_eq!(view["saved"]["download_limit_kib"], 512, "{view}");
        assert_eq!(view["saved"]["upload_limit_kib"], 64, "{view}");
        server
            .save_settings(r#"{"download_limit_kib":null,"upload_limit_kib":0}"#)
            .expect("clear limits");
        let view: serde_json::Value =
            serde_json::from_str(&server.settings_json()).expect("settings JSON");
        assert!(view["saved"]["download_limit_kib"].is_null(), "{view}");
        assert_eq!(view["saved"]["upload_limit_kib"], 0, "{view}");
        server.stop();
    }

    /// A save from the TV's screen applies what the console's does at once, and
    /// keeps what it does not name: the console may have changed that since the
    /// screen opened. Null is the default.
    #[test]
    fn a_tv_save_changes_only_what_it_names_and_applies_the_limits() {
        let directory = tempfile::tempdir().expect("temporary state directory");
        let server = Server::start(directory.path(), "test-token", 0, true, None).expect("start");
        let view = || -> serde_json::Value {
            serde_json::from_str(&server.settings_json()).expect("settings JSON")
        };
        server
            .save_settings(r#"{"peers":30,"dht":false,"upload_limit_kib":64}"#)
            .expect("save");
        assert_eq!(view()["running"]["upload_limit_kib"], 64, "applies at once");
        server
            .save_settings(r#"{"cache_mib":96,"dht":null}"#)
            .expect("save other fields");
        let saved = view()["saved"].clone();
        assert_eq!(saved["cache_mib"], 96, "{saved}");
        assert_eq!(saved["peers"], 30, "not named, so kept: {saved}");
        assert!(saved["dht"].is_null(), "back to the default: {saved}");
        assert!(server.save_settings(r#"{"cache_mb":96}"#).is_err());
        assert!(server.save_settings("[]").is_err());
        server.stop();
    }

    /// A saved peer port another socket holds moves the engine to a free port,
    /// and the TV's Settings screen is told why.
    #[test]
    fn settings_report_a_peer_port_that_could_not_be_bound() {
        let directory = tempfile::tempdir().expect("temporary state directory");
        let taken = std::net::TcpListener::bind("0.0.0.0:0").expect("hold a port");
        let port = taken.local_addr().expect("held port").port();
        let server = Server::start(directory.path(), "test-token", 0, true, None).expect("start");
        server
            .save_settings(&format!(r#"{{"bt_port":{port}}}"#))
            .expect("save the held port");
        server.stop();
        let server = Server::start(directory.path(), "test-token", 0, true, None).expect("restart");
        let view: serde_json::Value =
            serde_json::from_str(&server.settings_json()).expect("settings JSON");
        assert!(view["bt_port_error"].is_string(), "{view}");
        assert_eq!(view["bt_port_failed"], port, "{view}");
        let running = view["running"]["bt_port"].as_u64().unwrap_or_default();
        assert!(
            running != 0 && running != u64::from(port),
            "a free port instead: {view}"
        );
        server.stop();
        drop(taken);
    }

    /// A blocking HTTP client for these tests. One client keeps its
    /// connection alive, so a request right after another arrives at once.
    struct Probe(tokio::runtime::Runtime, reqwest::Client);

    impl Probe {
        fn new() -> Self {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("client runtime");
            let client = seedpipe_engine::http_client()
                .redirect(reqwest::redirect::Policy::none())
                .no_proxy()
                .build()
                .expect("client");
            Self(runtime, client)
        }

        /// Whether the server at `ip` answers `/healthz` (a host firewall can hold
        /// up or drop the first connections to a fresh test binary).
        fn reachable(&self, ip: std::net::IpAddr, port: u16) -> bool {
            (0..3).any(|_| {
                self.0.block_on(async {
                    let host = std::net::SocketAddr::new(ip, port);
                    self.1
                        .get(format!("http://{host}/healthz"))
                        .timeout(Duration::from_secs(5))
                        .send()
                        .await
                        .is_ok_and(|response| response.status() == 200)
                })
            })
        }

        /// GET `path` on the server at `ip`: status and body.
        fn get(
            &self,
            ip: std::net::IpAddr,
            port: u16,
            path: &str,
            headers: &[(&str, &str)],
        ) -> (u16, String) {
            self.0.block_on(async {
                let host = std::net::SocketAddr::new(ip, port);
                let mut request = self.1.get(format!("http://{host}{path}"));
                for (name, value) in headers {
                    request = request.header(*name, *value);
                }
                let response = request.send().await.expect("response");
                let status = response.status().as_u16();
                (status, response.text().await.expect("body"))
            })
        }

        /// POST `body` to `path` on the server at `ip`: status, body and any
        /// `Set-Cookie`.
        fn post(
            &self,
            ip: std::net::IpAddr,
            port: u16,
            path: &str,
            headers: &[(&str, &str)],
            body: &str,
        ) -> (u16, String, String) {
            self.0.block_on(async {
                let host = std::net::SocketAddr::new(ip, port);
                let mut request = self
                    .1
                    .post(format!("http://{host}{path}"))
                    .body(body.to_owned());
                for (name, value) in headers {
                    request = request.header(*name, *value);
                }
                let response = request.send().await.expect("response");
                let status = response.status().as_u16();
                let cookie = response
                    .headers()
                    .get("set-cookie")
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default()
                    .to_owned();
                (status, response.text().await.expect("body"), cookie)
            })
        }
    }

    /// This machine's network address (no packet is sent), if it has one.
    fn lan_address() -> Option<std::net::IpAddr> {
        let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
        socket.connect("192.0.2.1:9").ok()?;
        let ip = socket.local_addr().ok()?.ip();
        (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
    }

    fn start(directory: &Path, surfaces: Surfaces) -> Server {
        Server::start_on(
            directory,
            "test-token",
            &[0],
            true,
            surfaces,
            &surfaces.access("test-token"),
            "seedpipe on Test TV",
            None,
        )
        .expect("start")
    }

    #[test]
    fn web_console_can_be_off() {
        let directory = tempfile::tempdir().expect("temporary state directory");
        let local = std::net::IpAddr::from([127, 0, 0, 1]);
        let bearer = [("authorization", "Bearer test-token")];
        let probe = Probe::new();
        let get = |ip, port, path, headers| probe.get(ip, port, path, headers);
        let server = start(
            directory.path(),
            Surfaces {
                web_console: false,
                lan_control: false,
                web_apps: false,
                dlna: false,
            },
        );
        for path in ["/ui", "/ui/settings", "/ui/assets/app.css"] {
            assert_eq!(get(local, server.port(), path, &[]).0, 404, "{path}");
        }
        assert_eq!(
            get(local, server.port(), "/api/v1/torrents", &bearer),
            (200, "[]".to_owned())
        );
        assert_eq!(get(local, server.port(), "/metrics", &bearer).0, 200);
        // Pairing codes are for the console's sign-in: no console, no codes.
        assert_eq!(
            probe
                .post(local, server.port(), "/api/v1/pairing", &bearer, "")
                .0,
            404
        );
        server.stop();
        #[cfg(feature = "web-ui")]
        {
            let server = start(directory.path(), Surfaces::default());
            assert_eq!(
                get(local, server.port(), "/ui", &[]).0,
                200,
                "on by default"
            );
            server.stop();
        }
    }

    /// "Control from network": the API answers LAN clients with the token in a
    /// header; off (the default) it stays loopback-only.
    #[test]
    fn lan_control_opens_the_api_to_the_network_with_the_token() {
        let Some(ip) = lan_address() else {
            eprintln!("skipped: this host has no network address");
            return;
        };
        let directory = tempfile::tempdir().expect("temporary state directory");
        let torrents = "/api/v1/torrents";
        let bearer = [("authorization", "Bearer test-token")];
        let probe = Probe::new();
        let get = |ip, port, path, headers| probe.get(ip, port, path, headers);
        let server = start(directory.path(), Surfaces::default());
        if !probe.reachable(ip, server.port()) {
            eprintln!("skipped: {ip} is not reachable from this host");
            server.stop();
            return;
        }
        let (status, body) = get(ip, server.port(), torrents, &bearer);
        assert_eq!(status, 403, "{body}");
        assert!(body.contains("local-control-only"), "{body}");
        server.stop();

        let server = start(
            directory.path(),
            Surfaces {
                web_console: false,
                lan_control: true,
                web_apps: false,
                dlna: false,
            },
        );
        assert!(probe.reachable(ip, server.port()));
        assert_eq!(
            get(ip, server.port(), torrents, &bearer),
            (200, "[]".to_owned())
        );
        assert_eq!(
            get(
                ip,
                server.port(),
                torrents,
                &[("x-seedpipe-token", "test-token")]
            )
            .0,
            200
        );
        assert_eq!(get(ip, server.port(), torrents, &[]).0, 401);
        assert_eq!(
            get(ip, server.port(), "/api/v1/torrents?token=test-token", &[]).0,
            401
        );
        assert_eq!(
            get(
                ip,
                server.port(),
                torrents,
                &[("authorization", "Bearer wrong")]
            )
            .0,
            401
        );
        assert_eq!(
            get(ip, server.port(), torrents, &bearer).0,
            429,
            "guesses are throttled"
        );
        server.stop();
    }

    /// "Web apps": CORS for every origin (a Lampa page on this TV, or a `file:`
    /// page with the `null` origin), while the token still decides.
    #[test]
    fn web_apps_get_cors_and_still_need_the_token() {
        let directory = tempfile::tempdir().expect("temporary state directory");
        let local = std::net::IpAddr::from([127, 0, 0, 1]);
        let probe = Probe::new();
        let cors = |port, headers: &[(&str, &str)]| {
            probe.0.block_on(async {
                let mut request = probe
                    .1
                    .get(format!("http://127.0.0.1:{port}/api/v1/torrents"));
                for (name, value) in headers {
                    request = request.header(*name, *value);
                }
                let response = request.send().await.expect("response");
                let allowed = response
                    .headers()
                    .get("access-control-allow-origin")
                    .map(|value| value.to_str().expect("ascii").to_owned());
                (response.status().as_u16(), allowed)
            })
        };
        let page = ("origin", "null");
        let bearer = ("authorization", "Bearer test-token");
        let off = start(
            directory.path(),
            Surfaces {
                web_console: false,
                lan_control: false,
                web_apps: false,
                dlna: false,
            },
        );
        assert_eq!(cors(off.port(), &[page, bearer]), (200, None));
        off.stop();
        let on = start(
            directory.path(),
            Surfaces {
                web_console: false,
                lan_control: false,
                web_apps: true,
                dlna: false,
            },
        );
        assert!(
            on.port() > 0
                && Surfaces {
                    web_console: false,
                    lan_control: false,
                    web_apps: true,
                    dlna: false
                }
                .listen_ip()
                .is_loopback()
        );
        assert_eq!(
            cors(on.port(), &[page, bearer]),
            (200, Some("null".to_owned()))
        );
        assert_eq!(cors(on.port(), &[page]).0, 401, "the token still decides");
        assert_eq!(Probe::new().get(local, on.port(), "/healthz", &[]).0, 200);
        on.stop();
    }

    /// A self-signed pair as PEM text, for `localhost` and loopback, and a
    /// client that trusts only its certificate.
    fn https_pair() -> (String, String, reqwest::Client) {
        let directory = tempfile::tempdir().expect("certificate directory");
        seedpipe_httpd::self_signed(Some(directory.path()), &[]).expect("certificate");
        let read = |name| std::fs::read_to_string(directory.path().join(name)).expect("PEM file");
        let cert = read(seedpipe_httpd::SELF_SIGNED_CERT_FILE);
        let client = seedpipe_engine::http_client()
            .tls_certs_only([reqwest::Certificate::from_pem(cert.as_bytes()).expect("root")])
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            // Every request sees the certificate served now.
            .pool_max_idle_per_host(0)
            .build()
            .expect("client");
        (cert, read(seedpipe_httpd::SELF_SIGNED_KEY_FILE), client)
    }

    fn free_port() -> u16 {
        let socket = std::net::TcpListener::bind("0.0.0.0:0").expect("free port");
        socket.local_addr().expect("address").port()
    }

    /// "Network access": HTTPS beside the plain listener, for the listed web
    /// origins, kept over restarts; a refused change leaves it as it was.
    #[test]
    fn network_access_serves_https_and_survives_bad_changes() {
        let directory = tempfile::tempdir().expect("temporary state directory");
        let page = "https://moviestracker.net";
        let (cert, key, client) = https_pair();
        let (other_cert, other_key, other_client) = https_pair();
        let port = free_port();
        let probe = Probe::new();
        let server = start(
            directory.path(),
            Surfaces {
                web_apps: true,
                ..Surfaces::default()
            },
        );
        let put = |http: u16, body: serde_json::Value| {
            probe.0.block_on(async {
                let response = probe
                    .1
                    .put(format!("http://127.0.0.1:{http}/api/v1/network-access"))
                    .bearer_auth("test-token")
                    .header("content-type", "application/json")
                    .body(body.to_string())
                    .send()
                    .await
                    .expect("response");
                let status = response.status().as_u16();
                (
                    status,
                    response.json::<serde_json::Value>().await.expect("JSON"),
                )
            })
        };
        let settings = |port: u16, hostname: &str, cert: &str, key: &str| {
            serde_json::json!({"enabled": true, "hostname": hostname, "port": port,
                "origins": [page], "certificate": cert, "key": key})
        };
        // Status and allowed origin of a listing a page on `origin` asks for.
        let list = |client: &reqwest::Client, port: u16, origin: &str, token: &str| {
            probe.0.block_on(async {
                let mut request = client
                    .get(format!("https://localhost:{port}/api/v1/torrents"))
                    .header("origin", origin);
                if !token.is_empty() {
                    request = request.bearer_auth(token);
                }
                let response = request.send().await.ok()?;
                let allowed = response
                    .headers()
                    .get("access-control-allow-origin")
                    .map(|value| value.to_str().expect("ascii").to_owned());
                Some((response.status().as_u16(), allowed))
            })
        };
        let served = Some((200, Some(page.to_owned())));

        let mut first = settings(port, "", &cert, &key);
        first["origins"] = serde_json::json!([]);
        let (status, view) = put(server.port(), first);
        assert_eq!(status, 200, "{view}");
        assert_eq!(view["hostname"], "localhost");
        assert_eq!(view["https_url"], format!("https://localhost:{port}"));
        assert!(
            view["certificate_expires"].is_string() && view["error"].is_null(),
            "{view}"
        );
        assert!(
            view.get("key").is_none() && !view.to_string().contains("PRIVATE"),
            "{view}"
        );
        assert_eq!(list(&client, port, page, "test-token"), Some((200, None)));
        assert_eq!(
            put(server.port(), settings(port, "localhost", "", "")).0,
            200
        );
        assert_eq!(list(&client, port, page, "test-token"), served);
        assert_eq!(
            list(&client, port, "https://evil.example", "test-token"),
            Some((200, None))
        );
        assert_eq!(
            list(&client, port, page, "").map(|(status, _)| status),
            Some(401)
        );

        // The preflight of a page on a public origin calling a LAN address, and
        // none for the settings themselves, even with Web apps on.
        probe.0.block_on(async {
            let preflight = |client: &reqwest::Client, url: String| {
                client
                    .request(reqwest::Method::OPTIONS, url)
                    .header("origin", page)
                    .header("access-control-request-method", "PUT")
                    .header("access-control-request-headers", "authorization")
                    .header("access-control-request-private-network", "true")
                    .send()
            };
            let answer = preflight(&client, format!("https://localhost:{port}/api/v1/torrents"))
                .await
                .expect("preflight");
            assert_eq!(answer.status(), 204);
            assert_eq!(answer.headers()["access-control-allow-origin"], page);
            assert_eq!(
                answer.headers()["access-control-allow-private-network"],
                "true"
            );
            for (client, origin) in [
                (&client, format!("https://localhost:{port}")),
                (&probe.1, format!("http://127.0.0.1:{}", server.port())),
            ] {
                let url = format!("{origin}/api/v1/network-access");
                let answer = preflight(client, url.clone()).await.expect("preflight");
                assert!(
                    !answer.headers().contains_key("access-control-allow-origin"),
                    "{url}"
                );
                let read = client
                    .get(url)
                    .header("origin", page)
                    .bearer_auth("test-token")
                    .send()
                    .await
                    .expect("read");
                assert_eq!(read.status(), 403);
            }
        });

        // Refused changes: the old listener, certificate and settings stay.
        let taken = std::net::TcpListener::bind("0.0.0.0:0").expect("hold a port");
        let held = taken.local_addr().expect("address").port();
        let mut wildcard = settings(port, "localhost", "", "");
        wildcard["origins"] = serde_json::json!(["*"]);
        for (bad, why) in [
            (
                settings(port, "localhost", &cert, &other_key),
                "does not match",
            ),
            (settings(port, "tv.example.net", "", ""), "does not cover"),
            (settings(port, "localhost", &cert, ""), "Import both"),
            (
                settings(port, "localhost", "junk", "junk"),
                "certificate chain",
            ),
            (settings(held, "localhost", "", ""), "Could not listen"),
            (settings(0, "localhost", "", ""), "from 1 to 65535"),
            (wildcard, "Wildcards"),
            (serde_json::json!({"enabled": "yes"}), "send a JSON object"),
        ] {
            let (status, problem) = put(server.port(), bad);
            assert!(matches!(status, 400 | 422), "{why}: {status}");
            assert!(
                problem["detail"]
                    .as_str()
                    .is_some_and(|detail| detail.contains(why)),
                "{why}: {problem}"
            );
            assert_eq!(list(&client, port, page, "test-token"), served, "{why}");
        }

        // A new pair on the same port, then a new port with the pair kept.
        assert_eq!(
            put(
                server.port(),
                settings(port, "localhost", &other_cert, &other_key)
            )
            .0,
            200
        );
        assert_eq!(list(&other_client, port, page, "test-token"), served);
        assert_eq!(
            list(&client, port, page, "test-token"),
            None,
            "the old certificate is gone"
        );
        let moved = free_port();
        assert_eq!(
            put(server.port(), settings(moved, "localhost", "", "")).0,
            200
        );
        assert_eq!(list(&other_client, moved, page, "test-token"), served);
        server.stop();

        // Kept over a restart, on the same port.
        let server = start(directory.path(), Surfaces::default());
        assert_eq!(list(&other_client, moved, page, "test-token"), served);
        let mut off = settings(moved, "localhost", "", "");
        off["enabled"] = false.into();
        let (status, view) = put(server.port(), off);
        assert!(status == 200 && view["https_url"].is_null(), "{view}");
        assert_eq!(list(&other_client, moved, page, "test-token"), None);
        // On again with the kept pair.
        assert_eq!(
            put(server.port(), settings(moved, "localhost", "", "")).0,
            200
        );
        assert_eq!(list(&other_client, moved, page, "test-token"), served);
        server.stop();
    }

    /// The console's form over HTTPS: signed in, it saves and stays; from
    /// another device over plain HTTP it takes no key.
    #[cfg(feature = "web-ui")]
    #[test]
    fn network_access_form_works_over_https() {
        let directory = tempfile::tempdir().expect("temporary state directory");
        let (cert, key, client) = https_pair();
        let (replacement_cert, replacement_key, replacement_client) = https_pair();
        let port = free_port();
        let probe = Probe::new();
        let server = start(directory.path(), Surfaces::default());
        let http = format!("http://127.0.0.1:{}", server.port());
        let https = format!("https://localhost:{port}");
        let form = |port: u16| {
            reqwest::multipart::Form::new()
                .text("hostname", "localhost")
                .text("port", port.to_string())
                .text(
                    "origins",
                    "https://moviestracker.net\r\nhttps://app.example.net\r\n",
                )
        };
        probe.0.block_on(async {
            let sign_in = async |client: &reqwest::Client, origin: &str| {
                let answer = client
                    .post(format!("{origin}/ui/session"))
                    .header("origin", origin)
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body("token=test-token")
                    .send()
                    .await
                    .expect("sign in");
                let cookie = answer.headers()["set-cookie"]
                    .to_str()
                    .expect("cookie")
                    .to_owned();
                cookie.split(';').next().unwrap_or_default().to_owned()
            };
            let post = async |client: &reqwest::Client, origin: &str, cookie: &str, form| {
                client
                    .post(format!("{origin}/ui/settings/network-access"))
                    .header("origin", origin)
                    .header("cookie", cookie)
                    .multipart(form)
                    .send()
                    .await
                    .expect("post")
            };
            // On the device itself: first import.
            let cookie = sign_in(&probe.1, &http).await;
            let first = reqwest::multipart::Form::new()
                .text("port", port.to_string())
                .text("enabled", "on")
                .text("certificate", cert)
                .text("key", key);
            let answer = post(&probe.1, &http, &cookie, first).await;
            assert_eq!(answer.status(), 200);
            let page = answer.text().await.expect("page");
            assert!(
                page.contains("Network settings saved.") && page.contains(&https),
                "{page}"
            );
            assert!(!page.contains("PRIVATE KEY"));

            // Over HTTPS under the certificate's name.
            let cookie = sign_in(&client, &https).await;
            let unsigned = post(&client, &https, "", form(port)).await;
            assert_eq!(unsigned.headers()["location"], "/ui");
            let answer = post(&client, &https, &cookie, form(port).text("enabled", "on")).await;
            assert_eq!(answer.headers()["location"], "/ui/settings#network-access");
            let page = client
                .get(format!("{https}/ui/settings"))
                .header("cookie", &cookie)
                .send()
                .await
                .expect("settings")
                .text()
                .await
                .expect("page");
            assert!(
                page.contains(">https://moviestracker.net\nhttps://app.example.net</textarea>"),
                "{page}"
            );
            // A refused form keeps what was typed.
            let typed = form(port).text("enabled", "on").text("certificate", "junk");
            let answer = post(&client, &https, &cookie, typed).await;
            assert_eq!(answer.status(), 422);
            let page = answer.text().await.expect("page");
            assert!(page.contains("Import both the certificate chain"), "{page}");
            // Moving the listener answers through it, with a link to the new one.
            let moved = free_port();
            let replacement = form(moved)
                .text("enabled", "on")
                .text("certificate", replacement_cert)
                .text("key", replacement_key);
            let answer = post(&client, &https, &cookie, replacement).await;
            assert_eq!(answer.status(), 200);
            assert!(
                answer
                    .text()
                    .await
                    .expect("page")
                    .contains(&format!("https://localhost:{moved}/ui/settings"))
            );
            let https_moved = format!("https://localhost:{moved}");
            let new_cookie = sign_in(&replacement_client, &https_moved).await;
            let page = replacement_client
                .get(format!("{https_moved}/ui/settings"))
                .header("cookie", new_cookie)
                .send()
                .await
                .expect("settings after rotation")
                .text()
                .await
                .expect("page");
            assert!(
                page.contains(">https://moviestracker.net\nhttps://app.example.net</textarea>")
            );

            // Another device over plain HTTP.
            if let Some(ip) = lan_address() {
                let lan = format!("http://{ip}:{}", server.port());
                if probe
                    .1
                    .get(format!("{lan}/healthz"))
                    .timeout(Duration::from_secs(5))
                    .send()
                    .await
                    .is_ok()
                {
                    let cookie = sign_in(&probe.1, &lan).await;
                    assert_eq!(
                        post(&probe.1, &lan, &cookie, form(port)).await.status(),
                        403
                    );
                    let page = probe
                        .1
                        .get(format!("{lan}/ui/settings"))
                        .header("cookie", &cookie)
                        .send()
                        .await
                        .expect("settings")
                        .text()
                        .await
                        .expect("page");
                    assert!(
                        page.contains("does not take a private key")
                            && !page.contains(r#"name="key""#)
                    );
                }
            }
        });
        server.stop();
    }

    /// With neither the console nor LAN control on, nothing on the network is
    /// offered, so the listener binds loopback alone.
    #[test]
    fn the_listener_is_loopback_only_with_both_surfaces_off() {
        let off = Surfaces {
            web_console: false,
            lan_control: false,
            web_apps: false,
            dlna: false,
        };
        assert!(off.listen_ip().is_loopback());
        assert!(
            Surfaces {
                web_console: false,
                lan_control: true,
                web_apps: false,
                dlna: false
            }
            .listen_ip()
            .is_unspecified()
        );
        assert_eq!(
            Surfaces::default().listen_ip().is_unspecified(),
            cfg!(feature = "web-ui"),
            "the console, when built, is on the LAN"
        );
        let directory = tempfile::tempdir().expect("temporary state directory");
        let server = start(directory.path(), off);
        let local = std::net::IpAddr::from([127, 0, 0, 1]);
        let bearer = [("authorization", "Bearer test-token")];
        assert_eq!(
            Probe::new()
                .get(local, server.port(), "/api/v1/torrents", &bearer)
                .0,
            200
        );
        if let Some(ip) = lan_address() {
            let refused = std::net::TcpStream::connect_timeout(
                &std::net::SocketAddr::new(ip, server.port()),
                Duration::from_secs(2),
            );
            assert!(refused.is_err(), "{ip} reached a loopback-only listener");
        }
        server.stop();
    }

    /// "DLNA for smart TVs" opens the listener to the LAN (in builds with the
    /// feature) and advertises `device.xml` at the LAN address, answering it
    /// neither over loopback nor from the TV's own address.
    #[test]
    fn dlna_is_off_by_default_and_advertises_the_device_when_on() {
        let off = Surfaces {
            web_console: false,
            lan_control: false,
            web_apps: false,
            dlna: false,
        };
        let on = Surfaces { dlna: true, ..off };
        assert!(!Surfaces::default().dlna);
        assert_eq!(on.listen_ip().is_unspecified(), cfg!(feature = "dlna"));
        let directory = tempfile::tempdir().expect("temporary state directory");
        let local = std::net::IpAddr::from([127, 0, 0, 1]);
        let probe = Probe::new();
        let server = start(directory.path(), off);
        assert_eq!(
            probe.get(local, server.port(), "/dlna/device.xml", &[]).0,
            404
        );
        server.stop();
        #[cfg(feature = "dlna")]
        {
            // SSDP binds in the background: wait a little for it.
            let advertised = |server: &Server| {
                (0..30).find_map(|_| {
                    server.dlna_location().or_else(|| {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                        None
                    })
                })
            };
            let server = start(directory.path(), on);
            // Never over loopback, where a local proxy could speak for anyone.
            assert_eq!(
                probe.get(local, server.port(), "/dlna/device.xml", &[]).0,
                403
            );
            let Some(location) = advertised(&server) else {
                // No IPv4 LAN address, or UDP 1900 refused: it keeps retrying.
                eprintln!("skipped: DLNA could not start on this host");
                server.stop();
                return;
            };
            let ip = lan_ipv4().expect("an address SSDP advertised");
            assert_eq!(
                location,
                format!("http://{ip}:{}/dlna/device.xml", server.port())
            );
            // The management API stays behind the token and loopback-only.
            let (status, body) = probe.get(local, server.port(), "/api/v1/torrents", &[]);
            assert_eq!(status, 401, "{body}");
            if !probe.reachable(ip.into(), server.port()) {
                eprintln!("skipped: the LAN address is not reachable from here");
                server.stop();
                return;
            }
            // Nor from this host's own LAN address (a proxy here could
            // target it); TVs elsewhere get it (crates/httpd tests).
            let (status, body) = probe.get(ip.into(), server.port(), "/dlna/device.xml", &[]);
            assert_eq!(status, 403, "{body}");
            let (status, body) = probe.get(
                ip.into(),
                server.port(),
                "/api/v1/torrents",
                &[("authorization", "Bearer test-token")],
            );
            assert_eq!(status, 403, "{body}");
            server.stop();
            // Advertised again after a restart.
            let server = start(directory.path(), on);
            assert!(advertised(&server).is_some());
            server.stop();
        }
    }

    /// Lampa on this TV with Web apps off: it asks, one press allows it, and
    /// the token it collects works at once; an in-place restart keeps that.
    #[test]
    fn allowing_an_app_turns_web_apps_on_without_a_restart() {
        let directory = tempfile::tempdir().expect("temporary state directory");
        let surfaces = Surfaces::default();
        let access = surfaces.access("test-token");
        let start = || {
            Server::start_on(
                directory.path(),
                "test-token",
                &[0],
                true,
                surfaces,
                &access,
                "",
                None,
            )
            .expect("start")
        };
        let server = start();
        let (local, port) = (std::net::IpAddr::from([127, 0, 0, 1]), server.port());
        let probe = Probe::new();
        let page = [("origin", "null"), ("content-type", "application/json")];
        let (status, body, _) = probe.post(
            local,
            port,
            "/api/v1/access/ask",
            &page,
            r#"{"name":"Lampa"}"#,
        );
        assert_eq!(status, 201, "{body}");
        let asked: serde_json::Value = serde_json::from_str(&body).expect("JSON");
        let claim = serde_json::json!({ "secret": asked["secret"] }).to_string();
        let waiting = access.waiting();
        assert!(waiting[0].local && !waiting[0].opens_network);
        assert!(!access.web_apps());
        assert!(access.allow(&waiting[0].id));
        let (_, body, _) = probe.post(local, port, "/api/v1/access/claim", &page, &claim);
        assert!(body.contains("test-token"), "{body}");
        let cors = |port: u16| {
            probe.0.block_on(async {
                let response = probe
                    .1
                    .get(format!("http://127.0.0.1:{port}/api/v1/torrents"))
                    .header("origin", "null")
                    .bearer_auth("test-token")
                    .send()
                    .await
                    .expect("response");
                (
                    response.status().as_u16(),
                    response
                        .headers()
                        .contains_key("access-control-allow-origin"),
                )
            })
        };
        assert_eq!(cors(port), (200, true));
        assert!(
            !access.lan_control(),
            "an app on this TV needs no network control"
        );
        server.stop();
        let server = start();
        assert_eq!(cors(server.port()), (200, true));
        server.stop();
    }

    /// The Phone panel's QR code carries a one-time pairing code instead of
    /// the token: the app issues it over loopback with the token, and a
    /// browser signs in with it once.
    #[cfg(feature = "web-ui")]
    #[test]
    fn pairing_codes_sign_the_console_in_once() {
        let directory = tempfile::tempdir().expect("temporary state directory");
        let server = start(directory.path(), Surfaces::default());
        let (local, port) = (std::net::IpAddr::from([127, 0, 0, 1]), server.port());
        let probe = Probe::new();
        assert_eq!(probe.post(local, port, "/api/v1/pairing", &[], "").0, 401);
        let bearer = [("authorization", "Bearer test-token")];
        let (status, body, _) = probe.post(local, port, "/api/v1/pairing", &bearer, "");
        assert_eq!(status, 201, "{body}");
        let issued: serde_json::Value = serde_json::from_str(&body).expect("pairing JSON");
        let code = issued["code"].as_str().expect("a code").to_owned();
        assert_eq!(code.len(), 9, "XXXX-XXXX: {code}");
        // As the console's own sign-in page sends it.
        let origin = format!("http://127.0.0.1:{port}");
        let form = [
            ("content-type", "application/x-www-form-urlencoded"),
            ("origin", origin.as_str()),
        ];
        let (status, _, cookie) =
            probe.post(local, port, "/ui/pair", &form, &format!("code={code}"));
        assert_eq!(status, 303);
        assert!(cookie.starts_with("seedpipe_ui="), "{cookie}");
        // Past the one-guess-a-second throttle, so the answer is about the code.
        std::thread::sleep(Duration::from_millis(1100));
        let (status, _, _) = probe.post(local, port, "/ui/pair", &form, &format!("code={code}"));
        assert_eq!(status, 401, "a code works once");
        server.stop();
    }

    #[test]
    fn taken_port_falls_back_to_the_next() {
        let directory = tempfile::tempdir().expect("temporary state directory");
        let taken = std::net::TcpListener::bind(("0.0.0.0", 0)).expect("bind a port");
        let busy = taken.local_addr().expect("address").port();
        let server = Server::start_on(
            directory.path(),
            "test-token",
            &[busy, 0],
            true,
            Surfaces::default(),
            &Surfaces::default().access("test-token"),
            "",
            None,
        )
        .expect("start on the fallback port");
        assert_ne!(server.port(), busy);
        server.stop();
        let error = Server::start(directory.path(), "test-token", busy, true, None)
            .err()
            .expect("only a taken port");
        assert!(error.contains(&format!(":{busy}")), "{error}");
    }
}
