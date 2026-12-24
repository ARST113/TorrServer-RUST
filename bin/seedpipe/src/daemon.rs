//! The long-running HTTP server and its local control client.

use std::{
    io::IsTerminal,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use clap::{Args, ValueEnum};
use seedpipe::host::{peer_limit, playback_secret};
use seedpipe_engine::{Engine, EngineConfig, Id20, Link, MetaStore, TorrentCategory};
use seedpipe_httpd::{Authenticator, NoAuth, TokenAuth};
use tokio::{net::TcpListener, sync::watch, task::JoinSet};

pub(crate) const TORRENTS: &str = "/api/v1/torrents";
const RESUME: &str = "/api/v1/resume";

#[derive(Clone, Copy, Debug, ValueEnum, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Profile {
    Desktop,
    Tv,
}

impl Profile {
    fn name(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Tv => "tv",
        }
    }

    pub(crate) fn config(self) -> EngineConfig {
        match self {
            Self::Desktop => EngineConfig::default(),
            Self::Tv => EngineConfig::tv(),
        }
    }
}

#[derive(Args)]
pub(crate) struct ServeOptions {
    /// Read daemon defaults from a JSON file (default: config.json in the
    /// per-user config directory, when it exists; see seedpipe config show).
    ///
    /// Explicit flags and environment values take precedence over matching JSON
    /// settings. The selected profile supplies defaults for unspecified engine options.
    #[arg(long, value_name = "PATH", env = "SEEDPIPE_CONFIG")]
    config: Option<PathBuf>,
    /// Directory for torrent records, resume positions, and web settings.
    ///
    /// Defaults to the platform's per-user state directory. On Android,
    /// supply this option or SEEDPIPE_STATE_DIR to enable persistence.
    #[arg(long, value_name = "DIR", env = "SEEDPIPE_STATE_DIR")]
    state_dir: Option<PathBuf>,
    /// Run without saving daemon state.
    ///
    /// Torrents, resume positions, and web settings reset on restart.
    /// Restarting also invalidates previously signed playback URLs.
    #[arg(long)]
    no_state: bool,
    /// Plain HTTP bind address (default 127.0.0.1:7373).
    ///
    /// Use port 0 to select a free port. Management routes over plain HTTP
    /// accept only loopback clients, unless --lan-control is set.
    #[arg(
        long,
        value_name = "IP:PORT",
        env = "SEEDPIPE_LISTEN",
        help_heading = "Listeners and authentication"
    )]
    listen: Option<SocketAddr>,
    /// Enable an additional HTTPS listener at this address.
    ///
    /// Provide both --tls-cert and --tls-key. HTTPS management from other
    /// devices also requires a configured token.
    #[arg(
        long,
        value_name = "IP:PORT",
        env = "SEEDPIPE_HTTPS_LISTEN",
        help_heading = "Listeners and authentication"
    )]
    https_listen: Option<SocketAddr>,
    /// PEM certificate chain for the HTTPS listener.
    #[arg(
        long,
        value_name = "PEM_FILE",
        env = "SEEDPIPE_TLS_CERT",
        help_heading = "Listeners and authentication"
    )]
    tls_cert: Option<PathBuf>,
    /// PEM private key matching the HTTPS certificate.
    ///
    /// RSA, ECDSA P-256 or P-384, or Ed25519 (P-521 is not supported).
    #[arg(
        long,
        value_name = "PEM_FILE",
        env = "SEEDPIPE_TLS_KEY",
        help_heading = "Listeners and authentication"
    )]
    tls_key: Option<PathBuf>,
    /// Serve HTTPS with a self-signed certificate instead of --tls-cert and --tls-key.
    ///
    /// Made at the first start for localhost, loopback and the LAN address, and
    /// kept in the state directory (renewed 30 days before it expires; new at
    /// every start without state). No CA vouches for it, so clients pin its
    /// SHA-256 fingerprint, which serve prints and the pairing QR code carries.
    #[arg(long, conflicts_with_all = ["tls_cert", "tls_key"], help_heading = "Listeners and authentication")]
    tls_self_signed: bool,
    /// Advertise the HTTP listener on the LAN with multicast DNS.
    ///
    /// Announces an _http._tcp service named "seedpipe on HOST" at HOST.local,
    /// so phones and apps can find it without an address. Needs a LAN --listen
    /// address (IPv4).
    #[cfg(all(unix, feature = "mdns"))]
    #[arg(long, help_heading = "Listeners and authentication")]
    mdns: bool,
    /// Serve the library to smart TVs as a DLNA media server.
    ///
    /// TVs (Samsung, LG, Sony), Kodi and VLC on the LAN then list "seedpipe on
    /// HOST" and play from it with nothing installed. Read-only and without a
    /// password, like every DLNA server: any device on the LAN can browse and
    /// play the library. Needs a LAN --listen address (IPv4).
    #[cfg(feature = "dlna")]
    #[arg(long, help_heading = "Listeners and authentication")]
    dlna: bool,
    /// RAM budget for torrent payload cache, e.g. 32MiB or 64MB.
    ///
    /// A bare number means bytes. Defaults to 64 MiB on desktop or 32 MiB on tv.
    /// The engine may raise the budget to fit four pieces for every torrent.
    #[arg(long, value_name = "SIZE", env = "SEEDPIPE_CACHE", value_parser = crate::parse_size, help_heading = "Torrent engine")]
    cache: Option<u64>,
    /// Most the cache may grow to while a stream downloads flat out, e.g.
    /// 256MiB, or off.
    ///
    /// The cache grows in steps toward this total while a reader is
    /// download-bound and more readahead helps, only as far as half the
    /// memory available beyond 1 GiB, and shrinks back to --cache about 10 s
    /// after. Never below --cache: a value at or under it is off. Defaults to
    /// 256 MiB on desktop or 128 MiB on tv.
    #[arg(long, value_name = "SIZE|off", env = "SEEDPIPE_CACHE_BURST", value_parser = crate::parse_burst, help_heading = "Torrent engine")]
    cache_burst: Option<u64>,
    /// Target number of connected peers per torrent.
    ///
    /// Defaults to 80 on desktop or 40 on tv. The process file-descriptor
    /// limit may reduce the effective target.
    #[arg(
        long = "peer-target",
        alias = "peers",
        value_name = "COUNT",
        env = "SEEDPIPE_PEERS",
        value_parser = crate::parse_peers,
        help_heading = "Torrent engine"
    )]
    peers: Option<usize>,
    /// Engine profile (default desktop).
    ///
    /// Select tv for a smaller cache, fewer peer connections and one hashing thread.
    /// Run seedpipe doctor --profile tv to inspect the effective defaults.
    #[arg(
        long,
        env = "SEEDPIPE_PROFILE",
        value_enum,
        help_heading = "Torrent engine"
    )]
    profile: Option<Profile>,
    /// BitTorrent listening port (IPv6 and IPv4). Port 0 selects a free port
    /// automatically (default) and, with daemon state, keeps it across restarts
    /// while it stays free. A port that cannot be bound falls back to a free one.
    #[arg(
        long,
        value_name = "PORT",
        env = "SEEDPIPE_BT_PORT",
        help_heading = "Torrent engine"
    )]
    bt_port: Option<u16>,
    /// Enable shared-token authentication for management and playback.
    ///
    /// Prefer setting SEEDPIPE_TOKEN in the daemon and control CLI environments.
    /// If the web console is enabled, sign in with the same token. Signed playback
    /// URLs let external players open media without sending a token header.
    #[arg(long, env = "SEEDPIPE_TOKEN", hide_env_values = true, value_parser = clap::builder::NonEmptyStringValueParser::new(), help_heading = "Listeners and authentication")]
    token: Option<String>,
    /// Accept management over plain HTTP from other devices on the network.
    ///
    /// Requires a token (--token or SEEDPIPE_TOKEN): clients send it in an
    /// Authorization: Bearer or X-Seedpipe-Token header, never in a URL, and wrong
    /// guesses are limited to about one per second per client. Plain HTTP sends the
    /// token in cleartext, so use this on a network you trust (or HTTPS instead).
    /// Also admits LAN browsers to the web console when it is on. Listen on a
    /// non-loopback address, e.g. --listen 0.0.0.0:7373. Overrides "lan_control"
    /// in the --config file; SEEDPIPE_LAN_CONTROL=0 or --no-lan-control turns it off.
    #[arg(long, env = "SEEDPIPE_LAN_CONTROL", value_name = "BOOL", num_args = 0..=1, require_equals = true, default_missing_value = "true", value_parser = clap::builder::BoolishValueParser::new(), help_heading = "Listeners and authentication")]
    lan_control: Option<bool>,
    /// Keep management over plain HTTP loopback-only, whatever the --config file
    /// or SEEDPIPE_LAN_CONTROL says (the default).
    // No `overrides_with`: clap treats overrides as conflicts once the env value
    // is applied, so SEEDPIPE_LAN_CONTROL=1 with --no-lan-control would fail to
    // parse. lan_control_flag() gives --no-lan-control precedence instead.
    #[arg(long, help_heading = "Listeners and authentication")]
    no_lan_control: bool,
    /// Also play without a token for requests to this host name (repeatable).
    ///
    /// Without a token, playback answers only requests addressed to an IP
    /// address, localhost or a local name (one label, or ending in .local, .lan,
    /// .home.arpa or .internal), so a web page cannot reach it by pointing its
    /// own DNS name at this server. Name a reverse proxy's or a dynamic DNS name
    /// here. The web console's playback origin is allowed too.
    #[arg(
        long = "allow-host",
        value_name = "NAME",
        help_heading = "Listeners and authentication"
    )]
    allow_hosts: Vec<String>,
    /// Let web pages on this origin call the API and read media (repeatable).
    ///
    /// For example https://player.example or http://192.168.1.20:8080. Pages
    /// there may read responses (CORS) to /api/v1, /stream, /playlist and
    /// /metrics, sending the token in a header or using signed playback URLs.
    /// Without a token, every page on a listed origin may also manage this
    /// server. Off unless given; the web console never allows other origins.
    ///
    /// `*` admits every origin, including the `null` origin of file pages and
    /// TV app wrappers (web apps such as Lampa). It requires a token, which
    /// pages then send in a header.
    #[arg(
        long = "cors-origin",
        value_name = "ORIGIN",
        value_parser = seedpipe_httpd::parse_cors_origin,
        help_heading = "Listeners and authentication"
    )]
    cors_origins: Vec<String>,
    /// Where clients reach this server, for absolute links in playlists and
    /// play responses, e.g. https://media.example.
    ///
    /// Without it, links use the Host the request named. Set it behind a
    /// reverse proxy or NAT whose public name the request does not carry. Its
    /// host is also allowed for tokenless playback (as with --allow-host), and
    /// the console uses it for playback links unless
    /// --web-ui-playback-origin is set.
    #[arg(
        long,
        value_name = "ORIGIN",
        value_parser = seedpipe_httpd::parse_public_origin,
        help_heading = "Listeners and authentication"
    )]
    public_origin: Option<String>,
    /// Believe a reverse proxy's X-Forwarded-Host, X-Forwarded-Proto and
    /// Forwarded headers when building links.
    ///
    /// Only behind a proxy that sets them and drops what clients send: anyone
    /// who can reach the listener directly could otherwise choose the host
    /// of the links in their own responses. --public-origin wins over them.
    #[arg(long, help_heading = "Listeners and authentication")]
    trust_proxy: bool,
    /// Fetch .torrent links that lead to loopback, LAN or link-local addresses,
    /// such as a Jackett or Prowlarr on this host or the LAN.
    ///
    /// Off by default: a client that adds a link could otherwise make this
    /// server send requests to its own local services, the LAN or a cloud
    /// metadata endpoint. Through --proxy the proxy resolves host names, so
    /// only addresses written in links (and localhost) are refused.
    #[arg(long, help_heading = "Listeners and authentication")]
    fetch_private: bool,
    /// Enable the browser console at /ui on the HTTP listener.
    ///
    /// Open http://127.0.0.1:7373/ui with the default listener. If SEEDPIPE_TOKEN
    /// or --token is set, sign in with that token. Conflicts with --no-web-ui.
    #[cfg(feature = "web-ui")]
    #[arg(long, help_heading = "Web console")]
    web_ui: bool,
    /// Serve the API, playback and /metrics only, without the browser console.
    ///
    /// Overrides "web_ui": true in the --config file. Off is also the default.
    #[cfg(feature = "web-ui")]
    #[arg(long, conflicts_with = "web_ui", help_heading = "Web console")]
    no_web_ui: bool,
    /// Enable desktop HLS (MKV in browsers) for the console and the API. Find
    /// the worker beside seedpipe, then on PATH.
    #[cfg(all(feature = "web-ui", not(target_os = "android")))]
    #[arg(long, value_name = "WORKER", require_equals = true, num_args = 0..=1,
          default_missing_value = "seedpipe-hls-worker", env = "SEEDPIPE_HLS_WORKER",
          help_heading = "Web console")]
    web_hls: Option<PathBuf>,
    /// Default HTTP(S) playback origin reachable by external players.
    ///
    /// Set a scheme, host, and optional port, e.g. https://seedbox.example:8091.
    /// The console uses the browser origin by default. Its Settings page can override
    /// this value for newly generated console links.
    #[cfg(feature = "web-ui")]
    #[arg(long, value_name = "ORIGIN", value_parser = seedpipe_httpd::parse_web_playback_origin, help_heading = "Web console")]
    web_ui_playback_origin: Option<String>,
    /// Disable DHT peer discovery. Tracker discovery remains available.
    #[arg(long, help_heading = "Torrent engine")]
    no_dht: bool,
    /// Use DHT peer discovery even if the config file sets "no_dht".
    #[arg(long, conflicts_with = "no_dht", help_heading = "Torrent engine")]
    dht: bool,
    /// Ask only the trackers a torrent names, not the built-in public ones.
    ///
    /// The public ones are asked for every torrent not known to be private
    /// (a magnet link does not say until its metadata has arrived), unless the
    /// DHT is off.
    #[arg(long, help_heading = "Torrent engine")]
    no_public_trackers: bool,
    /// Disable UPnP mapping of the BitTorrent port.
    #[arg(long, help_heading = "Torrent engine")]
    no_upnp: bool,
    /// Disable NAT-PMP and PCP mapping of the BitTorrent port.
    #[arg(long, help_heading = "Torrent engine")]
    no_natpmp: bool,
    /// Disable local service discovery (BEP 14 multicast on the LAN).
    #[arg(long, help_heading = "Torrent engine")]
    no_lsd: bool,
    #[command(flatten)]
    egress: EgressArgs,
    /// Map the BitTorrent port with UPnP even if the config file sets "no_upnp".
    #[arg(long, conflicts_with = "no_upnp", help_heading = "Torrent engine")]
    upnp: bool,
    /// Fail a reader after this long without a needed piece (default 30, minimum 11).
    #[arg(long, value_name = "SECONDS", env = "SEEDPIPE_STALL_TIMEOUT", value_parser = clap::value_parser!(u32).range(11..), help_heading = "Torrent engine")]
    stall_timeout: Option<u32>,
    /// Fail a reader after this long waiting on one piece even while its data still
    /// arrives (default 300; never less than the stall timeout).
    #[arg(long, value_name = "SECONDS", env = "SEEDPIPE_STALL_HARD_LIMIT", value_parser = clap::value_parser!(u32).range(11..), help_heading = "Torrent engine")]
    stall_hard_limit: Option<u32>,
    /// With daemon state, unload a torrent asleep this long with no stream open
    /// back to its saved record; its next use loads it again (default 30, 0 = never).
    #[arg(
        long,
        value_name = "MINUTES",
        env = "SEEDPIPE_IDLE_UNLOAD",
        help_heading = "Torrent engine"
    )]
    idle_unload: Option<u32>,
    #[command(flatten)]
    limits: crate::RateLimitArgs,
    /// Refuse peers whose address is on this IP blocklist file.
    ///
    /// P2P (PeerGuardian) or eMule DAT ranges, CIDR blocks or single addresses,
    /// one per line; unpack compressed lists first. Read when a torrent first
    /// needs peers or a peer first connects; restart to read changes.
    #[cfg(feature = "blocklist")]
    #[arg(
        long,
        value_name = "PATH",
        env = "SEEDPIPE_BLOCKLIST",
        help_heading = "Torrent engine"
    )]
    blocklist: Option<PathBuf>,
    /// Encrypt peer connections (MSE/PE): off, prefer (default) or require.
    ///
    /// prefer tries encryption first and falls back to plaintext for peers that
    /// do not answer it, and accepts both inbound; require refuses plaintext both
    /// ways. Encryption hides the protocol from traffic shaping; it does not
    /// authenticate peers.
    #[cfg(feature = "mse")]
    #[arg(
        long,
        value_name = "POLICY",
        env = "SEEDPIPE_ENCRYPTION",
        value_enum,
        help_heading = "Torrent engine"
    )]
    encryption: Option<crate::EncryptionPolicy>,
    /// Keep a torrent whose players are all paused warm this long (default 300).
    ///
    /// While warm it keeps its 8 best peers and its cached pieces, so a resume
    /// starts at speed; then it sleeps, keeping only what the paused players
    /// read next. 0 turns the warm phase off: a paused torrent sleeps after
    /// the 3 s grace period, like one whose last player closed.
    #[arg(
        long,
        value_name = "SECONDS",
        env = "SEEDPIPE_KEEP_WARM",
        help_heading = "Torrent engine"
    )]
    keep_warm: Option<u32>,
    /// Let the computer idle-sleep while a player streams from it.
    ///
    /// By default macOS and Windows stay awake while a stream is reading (the
    /// display may still sleep). Linux has no such hook: run the daemon under
    /// systemd-inhibit instead.
    #[arg(long, help_heading = "Torrent engine")]
    no_keep_awake: bool,
    /// Do not ask GitHub once a day whether a newer seedpipe is out.
    ///
    /// The check sends one small request a day (your IP address and the
    /// seedpipe version); the web console and the TV app then show a notice.
    /// Nothing is downloaded or installed. The console's settings can also
    /// turn it off.
    #[arg(long, help_heading = "Updates")]
    no_update_check: bool,
    /// Check for a newer release even if the config file sets "no_update_check".
    #[arg(long, conflicts_with = "no_update_check", help_heading = "Updates")]
    update_check: bool,
}

#[derive(Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
struct FileConfig {
    state_dir: Option<PathBuf>,
    no_state: bool,
    listen: Option<SocketAddr>,
    https_listen: Option<SocketAddr>,
    tls_cert: Option<PathBuf>,
    tls_key: Option<PathBuf>,
    tls_self_signed: bool,
    #[cfg(all(unix, feature = "mdns"))]
    mdns: bool,
    #[cfg(feature = "dlna")]
    dlna: bool,
    cache: Option<String>,
    cache_burst: Option<String>,
    peers: Option<usize>,
    profile: Option<Profile>,
    bt_port: Option<u16>,
    token: Option<String>,
    lan_control: bool,
    allow_hosts: Vec<String>,
    cors_origins: Vec<String>,
    public_origin: Option<String>,
    trust_proxy: bool,
    fetch_private: bool,
    #[cfg(feature = "web-ui")]
    web_ui: bool,
    #[cfg(feature = "web-ui")]
    web_ui_playback_origin: Option<String>,
    no_dht: bool,
    no_public_trackers: bool,
    no_upnp: bool,
    no_natpmp: bool,
    no_lsd: bool,
    proxy: Option<String>,
    bind_interface: Option<String>,
    bind_address: Option<std::net::IpAddr>,
    stall_timeout: Option<u32>,
    stall_hard_limit: Option<u32>,
    idle_unload: Option<u32>,
    /// KiB/s; 0 is none.
    download_limit: Option<u32>,
    /// KiB/s; 0 is none.
    upload_limit: Option<u32>,
    #[cfg(feature = "blocklist")]
    blocklist: Option<PathBuf>,
    #[cfg(feature = "mse")]
    encryption: Option<crate::EncryptionPolicy>,
    keep_warm: Option<u32>,
    no_keep_awake: bool,
    no_update_check: bool,
    /// The client commands' section, checked here so a typo fails early.
    #[serde(rename = "client")]
    _client: Option<crate::config::ClientConfig>,
}

/// The startup line naming the URL other devices use, for a wildcard
/// `listen` (a specific address is the one already printed). The web console
/// answers other devices only with LAN control (`lan_control`).
fn lan_line(
    listen: SocketAddr,
    lan: Option<std::net::IpAddr>,
    console: bool,
    lan_control: bool,
) -> Option<String> {
    if !listen.ip().is_unspecified() {
        return None;
    }
    let Some(ip) = lan else {
        return Some(format!(
            "listening on all interfaces, port {}, but no network address was found",
            listen.port()
        ));
    };
    let url = format!("http://{}", SocketAddr::new(ip, listen.port()));
    Some(match (console, lan_control) {
        (true, true) => format!("on the network at {url} (web console {url}/ui)"),
        (true, false) => format!(
            "on the network at {url} for playback (web console: this machine only, unless --lan-control)"
        ),
        (false, _) => format!("on the network at {url}"),
    })
}

/// An on/off setting from `--x`, `--no-x` and the config file's `no_x`: the
/// flags win; `None` leaves it to saved settings and the default (on).
fn switch(on: bool, off: bool, file_off: bool) -> Option<bool> {
    if on {
        Some(true)
    } else if off || file_off {
        Some(false)
    } else {
        None
    }
}

/// Parse a config file as serve does, so `config show` refuses what serve would.
pub(crate) fn check_config(path: &Path, bytes: &[u8]) -> Result<(), String> {
    parse_config(path, bytes).map(drop)
}

fn parse_config(path: &Path, bytes: &[u8]) -> Result<FileConfig, String> {
    let file: FileConfig =
        serde_json::from_slice(bytes).map_err(|e| format!("config {}: {e}", path.display()))?;
    // The same minimum as `--stall-hard-limit`. The stall timeout is checked
    // where it is in effect, as `--stall-timeout` may replace it.
    if let Some(secs) = file.stall_hard_limit {
        crate::config::stall_secs(secs)
            .map_err(|e| format!("config {}: stall_hard_limit {e}", path.display()))?;
    }
    Ok(file)
}

impl ServeOptions {
    /// `--lan-control[=BOOL]` / `SEEDPIPE_LAN_CONTROL` / `--no-lan-control`:
    /// `Some` when any is given (it wins over the config file), `None` to use the
    /// file's `lan_control`. `--no-lan-control` wins over the environment.
    fn lan_control_flag(&self) -> Option<bool> {
        if self.no_lan_control {
            Some(false)
        } else {
            self.lan_control
        }
    }

    /// `--web-ui` / `--no-web-ui`: `Some` when either is given (it wins over the
    /// config file), `None` to use the file's `web_ui`.
    #[cfg(feature = "web-ui")]
    fn web_ui_flag(&self) -> Option<bool> {
        match (self.web_ui, self.no_web_ui) {
            (true, _) => Some(true),
            (false, true) => Some(false),
            (false, false) => None,
        }
    }
}

/// `--idle-unload` minutes as the engine's idle unload delay; 0 never unloads.
fn idle_unload(minutes: u32) -> Option<Duration> {
    (minutes > 0).then(|| Duration::from_secs(u64::from(minutes) * 60))
}

/// `--proxy`, `--bind-interface` and `--bind-address` (and their environment
/// variables), for `serve`, `stream` and `info`. They are parsed in every build
/// so that one without the `proxy` feature refuses them: ignoring them would
/// send the traffic directly, the opposite of what they ask for.
#[derive(Args, Clone, Debug, Default)]
pub(crate) struct EgressArgs {
    /// Send peer and tracker traffic only through this SOCKS5 proxy.
    ///
    /// socks5://[user:password@]host[:port]. A kill switch: when the proxy is
    /// down nothing connects, rather than connecting directly. Behind a proxy
    /// seedpipe takes no inbound peers and uses no uTP, UDP trackers, DHT, LSD
    /// or port mapping; tracker host names are resolved by the proxy.
    #[arg(long, value_name = "URL", env = "SEEDPIPE_PROXY", hide_env_values = true, conflicts_with_all = ["bind_interface", "bind_address"], hide = cfg!(not(feature = "proxy")), help_heading = "Egress")]
    proxy: Option<String>,
    /// Send and accept peer, tracker and DHT traffic only through this network
    /// interface, such as a VPN's tun0 (not on Windows).
    ///
    /// A kill switch: while the interface is missing nothing connects. LSD and
    /// port mapping are off. On Linux and Android, binding to an interface
    /// needs CAP_NET_RAW before kernel 5.7.
    #[arg(
        long,
        value_name = "NAME",
        env = "SEEDPIPE_BIND_INTERFACE",
        conflicts_with = "bind_address",
        hide = cfg!(not(feature = "proxy")),
        help_heading = "Egress"
    )]
    bind_interface: Option<String>,
    /// Send and accept peer, tracker and DHT traffic only from this local
    /// address. LSD and port mapping are off; UDP trackers are asked only when
    /// this is the only routable address of its interface (never on Windows).
    #[arg(
        long,
        value_name = "IP",
        env = "SEEDPIPE_BIND_ADDRESS",
        hide = cfg!(not(feature = "proxy")),
        help_heading = "Egress"
    )]
    bind_address: Option<std::net::IpAddr>,
}

impl EgressArgs {
    fn is_set(&self) -> bool {
        self.proxy.is_some() || self.bind_interface.is_some() || self.bind_address.is_some()
    }

    /// Set `cfg.egress` from at most one of a proxy URL, an interface and an
    /// address; an error for anything else, and in a build without the
    /// `proxy` feature for any of them.
    pub(crate) fn apply(self, cfg: &mut EngineConfig) -> Result<(), String> {
        #[cfg(feature = "proxy")]
        {
            cfg.egress = egress(self.proxy, self.bind_interface, self.bind_address)?;
            Ok(())
        }
        #[cfg(not(feature = "proxy"))]
        {
            let _ = cfg;
            if self.is_set() {
                return Err(
                    "proxy, bind_interface and bind_address need a seedpipe built with \
                     the proxy cargo feature; this build would send the traffic directly"
                        .to_owned(),
                );
            }
            Ok(())
        }
    }
}

/// The egress from at most one of a proxy URL, an interface and an address.
#[cfg(feature = "proxy")]
fn egress(
    proxy: Option<String>,
    interface: Option<String>,
    address: Option<std::net::IpAddr>,
) -> Result<Option<seedpipe_wire::Egress>, String> {
    use seedpipe_wire::{Egress, Socks5Proxy};
    match (proxy, interface, address) {
        (None, None, None) => Ok(None),
        (Some(url), None, None) => Ok(Some(Egress::Socks5(Socks5Proxy::parse(&url)?))),
        (None, Some(name), None) if cfg!(windows) => Err(format!(
            "binding to interface {name} is not supported on Windows; use bind_address"
        )),
        (None, Some(name), None) if !name.is_empty() => Ok(Some(Egress::Interface(name))),
        (None, None, Some(ip)) if !ip.is_unspecified() => Ok(Some(Egress::Address(ip))),
        _ => Err("set one of proxy, bind_interface and bind_address (an interface name, or a specific address)".to_owned()),
    }
}

/// `--keep-warm` / `SEEDPIPE_KEEP_WARM` (seconds) wins over the config file's
/// `keep_warm`; neither keeps the profile's `default`.
fn keep_warm(flag: Option<u32>, file: Option<u32>, default: Duration) -> Duration {
    flag.or(file)
        .map_or(default, |secs| Duration::from_secs(u64::from(secs)))
}

/// Fewest characters, not counting dashes and spaces, that `serve` accepts
/// without a warning in a token other devices use: a random `XXXX-XXXX`, as
/// the TV app makes and pairing codes are (40 bits). Every guess from another
/// device goes through the per-client sign-in throttle (about one a second per
/// address, some 65 a second in all), which puts a random one centuries out of
/// reach. Length cannot tell a random token from `ABCD-1234`, and behind a
/// reverse proxy (every client loopback, unthrottled, so no warning here) a
/// long one is still needed (docs/guide.md).
const SHORT_TOKEN: usize = 8;

/// A startup warning for a `token` with fewer than [`SHORT_TOKEN`] characters
/// besides dashes and spaces that other devices or web pages send (`remote`:
/// HTTPS, LAN control or CORS for every origin): it is the only key to
/// management. `suggest` makes a random
/// `XXXX-XXXX` to offer instead, asked only when the warning is due; the
/// caller gives none when stderr is a service's log, which would keep it.
fn short_token_warning(
    token: &str,
    remote: bool,
    suggest: impl FnOnce() -> Option<String>,
) -> Option<String> {
    let symbols = token
        .chars()
        .filter(|c| *c != '-' && !c.is_whitespace())
        .count();
    (remote && symbols < SHORT_TOKEN).then(|| {
        let instead = suggest().map_or_else(
            || "a random XXXX-XXXX one".to_owned(),
            |token| format!("a random one such as {token}"),
        );
        format!(
            "warning: the token has fewer than {SHORT_TOKEN} characters (not counting dashes and spaces), and other devices or web pages can try it to manage this server; use {instead}"
        )
    })
}

/// Which surfaces a `serve` runs, for the startup report.
struct Surfaces {
    console: bool,
    lan_control: bool,
    https: Option<bool>,
}

impl Surfaces {
    /// One line for stderr: what is on, and who may manage it.
    fn report(&self) -> String {
        let api = if self.lan_control {
            "API on (plain HTTP management: loopback, or LAN with the token)"
        } else {
            "API on (plain HTTP management: loopback only)"
        };
        let console = if self.console {
            "web console on at /ui"
        } else {
            "web console off"
        };
        let https = match self.https {
            None => "HTTPS off",
            Some(true) => "HTTPS on (remote management with the token)",
            Some(false) => "HTTPS on (management: loopback only)",
        };
        format!(
            "seedpipe: {api}; {console}; LAN control {}; metrics on at /metrics; {https}",
            if self.lan_control { "on" } else { "off" }
        )
    }
}

pub(crate) async fn serve(options: ServeOptions) -> Result<(), String> {
    // --config or SEEDPIPE_CONFIG, else the per-user default when it exists.
    let config = options
        .config
        .clone()
        .or_else(|| crate::config::default_path().filter(|p| p.is_file()));
    let file: FileConfig = match config.as_deref() {
        Some(path) => {
            if options.config.is_none() {
                eprintln!("seedpipe: config {}", path.display());
            }
            parse_config(path, &crate::config::read(path)?)?
        }
        None => FileConfig::default(),
    };
    let profile = options.profile.or(file.profile).unwrap_or(Profile::Desktop);
    let mut cfg = profile.config();
    let cache_in_file = file.cache.is_some();
    cfg.cache_bytes = match (options.cache, file.cache) {
        (Some(bytes), _) => bytes,
        (None, Some(size)) => crate::parse_size(&size)?,
        (None, None) => cfg.cache_bytes,
    };
    let burst_in_file = file.cache_burst.is_some();
    cfg.cache_burst_bytes = match (options.cache_burst, file.cache_burst) {
        (Some(bytes), _) => bytes,
        (None, Some(size)) => crate::parse_burst(&size)?,
        (None, None) => cfg.cache_burst_bytes,
    };
    let locked = seedpipe_engine::Locked {
        cache: options.cache.is_some() || cache_in_file,
        cache_burst: options.cache_burst.is_some() || burst_in_file,
        peers: options.peers.is_some() || file.peers.is_some(),
        bt_port: options.bt_port.is_some() || file.bt_port.is_some(),
        dht: switch(options.dht, options.no_dht, file.no_dht).is_some(),
        upnp: switch(options.upnp, options.no_upnp, file.no_upnp).is_some(),
        natpmp: options.no_natpmp || file.no_natpmp,
        public_trackers: options.no_public_trackers || file.no_public_trackers,
        stall_timeout: options.stall_timeout.is_some() || file.stall_timeout.is_some(),
        download_limit: options.limits.download_limit.is_some() || file.download_limit.is_some(),
        upload_limit: options.limits.upload_limit.is_some() || file.upload_limit.is_some(),
        update_check: switch(
            options.update_check,
            options.no_update_check,
            file.no_update_check,
        )
        .is_some(),
    };
    let download_limit = options.limits.download_limit.or(file.download_limit);
    let upload_limit = options.limits.upload_limit.or(file.upload_limit);
    crate::RateLimitArgs {
        download_limit,
        upload_limit,
    }
    .apply(&mut cfg)?;
    #[cfg(feature = "blocklist")]
    {
        cfg.blocklist = crate::blocklist_file(options.blocklist.clone().or(file.blocklist))?;
    }
    #[cfg(feature = "mse")]
    if let Some(policy) = options.encryption.or(file.encryption) {
        cfg.encryption = policy.into();
    }
    cfg.peer_target = options.peers.or(file.peers).unwrap_or(cfg.peer_target);
    // Only the file's can be 0 (`--peers` refuses it), and only when in effect.
    if cfg.peer_target == 0 {
        return Err("peers: at least 1 peer is needed".to_owned());
    }
    cfg.dht = switch(options.dht, options.no_dht, file.no_dht).unwrap_or(true);
    // A flag or the config file decides UPnP when it says; otherwise the
    // profile does. The others are only turned off.
    if let Some(upnp) = switch(options.upnp, options.no_upnp, file.no_upnp) {
        cfg.upnp = upnp;
    }
    cfg.natpmp &= !(options.no_natpmp || file.no_natpmp);
    cfg.public_trackers &= !(options.no_public_trackers || file.no_public_trackers);
    cfg.lsd &= !(options.no_lsd || file.no_lsd);
    cfg.fetch_private = options.fetch_private || file.fetch_private;
    if let Some(check) = switch(
        options.update_check,
        options.no_update_check,
        file.no_update_check,
    ) {
        cfg.update_check = check;
    }
    let egress = if options.egress.is_set() {
        options.egress.clone()
    } else {
        EgressArgs {
            proxy: file.proxy,
            bind_interface: file.bind_interface,
            bind_address: file.bind_address,
        }
    };
    egress.apply(&mut cfg)?;
    #[cfg(feature = "proxy")]
    if let Some(egress) = &cfg.egress {
        eprintln!("seedpipe: peer and tracker traffic only through {egress}");
    }
    let stall_timeout = options.stall_timeout.or(file.stall_timeout).unwrap_or(30);
    crate::config::stall_secs(stall_timeout).map_err(|e| format!("stall_timeout {e}"))?;
    cfg.sched.stall_ladder[3] = seedpipe_types::ticks::secs(u64::from(stall_timeout));
    if let Some(secs) = options.stall_hard_limit.or(file.stall_hard_limit) {
        cfg.sched.stall_hard_limit = seedpipe_types::ticks::secs(u64::from(secs));
    }
    if let Some(minutes) = options.idle_unload.or(file.idle_unload) {
        cfg.idle_unload = idle_unload(minutes);
    }
    cfg.keep_warm = keep_warm(options.keep_warm, file.keep_warm, cfg.keep_warm);
    cfg.listen = Some(SocketAddr::from((
        std::net::Ipv6Addr::UNSPECIFIED,
        options.bt_port.or(file.bt_port).unwrap_or(0),
    )));
    #[cfg(feature = "web-ui")]
    let web_ui = options.web_ui_flag().unwrap_or(file.web_ui);
    let lan_control = options.lan_control_flag().unwrap_or(file.lan_control);
    let token = options.token.or(file.token);
    let remote_https_control = token.is_some();
    let torrserver = seedpipe_httpd::TorrServerAuth::from_env()?;
    if token.as_deref() == Some("") {
        return Err("token must be nonempty".to_owned());
    }
    let cors = seedpipe_httpd::CorsOrigins::new(
        options.cors_origins.into_iter().chain(file.cors_origins),
    )?;
    // With CORS for every origin, any web page open on this host may try it.
    let remote_token =
        lan_control || options.https_listen.or(file.https_listen).is_some() || cors.admits_any();
    if let Some(warning) = token.as_deref().and_then(|token| {
        // A suggested token on a terminal only, like the pairing code: a
        // service's log would keep it.
        short_token_warning(token, remote_token, || {
            std::io::IsTerminal::is_terminal(&std::io::stderr())
                .then(seedpipe_httpd::random_short_token)
                .flatten()
        })
    }) {
        eprintln!("seedpipe: {warning}");
    }
    let public = seedpipe_httpd::PublicOrigin {
        origin: match options.public_origin.or(file.public_origin) {
            Some(origin) => Some(seedpipe_httpd::parse_public_origin(&origin)?),
            None => None,
        },
        trust_proxy: options.trust_proxy || file.trust_proxy,
    };
    // The console adds its playback origin's host as its settings change.
    let playback_hosts = seedpipe_httpd::PlaybackHosts::new(
        options
            .allow_hosts
            .into_iter()
            .chain(file.allow_hosts)
            .chain(public.host()),
    );
    if cors.admits_any() && token.is_none() {
        return Err(
            "--cors-origin '*' requires a token (--token or SEEDPIPE_TOKEN): without one, any web page could manage this server"
                .to_owned(),
        );
    }
    if lan_control && token.is_none() {
        return Err(
            "--lan-control requires a token (--token or SEEDPIPE_TOKEN): without one, anyone on the network could manage this server"
                .to_owned(),
        );
    }
    let state_dir = if options.no_state || (options.state_dir.is_none() && file.no_state) {
        None
    } else {
        let explicit = options.state_dir.is_some() || file.state_dir.is_some();
        match options
            .state_dir
            .or(file.state_dir)
            .or_else(default_state_dir)
        {
            Some(dir) => {
                let store = open_store(&dir, profile, explicit, &mut cfg.store_error)?;
                Some((dir, store))
            }
            None => {
                eprintln!(
                    "seedpipe: no state directory (set --state-dir); torrents will not survive a restart"
                );
                None
            }
        }
    };
    // The directory also keeps the self-signed certificate when no store is
    // open (a build without `persist`, or a default store that failed).
    let (state_dir, store) = match state_dir {
        Some((dir, store)) => (Some(dir), store),
        None => (None, None),
    };
    let torrserver = torrserver.map(|config| config.with_card_store(store.clone()));
    // The web console's About shows this run's warnings and, kept here, the
    // previous run's, with whether it stopped cleanly.
    if let Some(dir) = &state_dir {
        seedpipe_httpd::recent::keep_in(dir);
    }
    seedpipe_httpd::recent::note_event(&format!(
        "started, seedpipe {}",
        seedpipe_types::build::VERSION
    ));
    let mut defaults = cfg;
    defaults.peer_target = peer_limit(defaults.peer_target);
    let pairing_token = token.clone();
    let auth: Arc<dyn Authenticator> = match (token, &store) {
        (Some(token), Some(store)) => Arc::new(TokenAuth::with_playback_secret(
            token,
            &playback_secret(store.as_ref())?,
        )),
        (Some(token), None) => Arc::new(TokenAuth::new(token)),
        (None, _) => Arc::new(NoAuth),
    };
    let http = bind(
        options
            .listen
            .or(file.listen)
            .unwrap_or(SocketAddr::from(([127, 0, 0, 1], 7373))),
    )
    .await?;
    // The self-signed certificate's fingerprint, and whether it is new.
    let mut pinned = None;
    let https = match (
        options.https_listen.or(file.https_listen),
        options.tls_cert.or(file.tls_cert),
        options.tls_key.or(file.tls_key),
        options.tls_self_signed || file.tls_self_signed,
    ) {
        (Some(addr), Some(cert), Some(key), false) => Some((
            bind(addr).await?,
            seedpipe_httpd::tls_acceptor(&cert, &key)
                .map_err(|e| format!("TLS configuration: {e}"))?,
        )),
        (Some(addr), None, None, true) => {
            let listener = bind(addr).await?;
            let ip = listener.local_addr().map_err(|e| e.to_string())?.ip();
            // A dual-stack `[::]` listener also takes the IPv4 LAN address.
            let ipv4 = (ip == std::net::IpAddr::from(std::net::Ipv6Addr::UNSPECIFIED))
                .then(|| lan_address(std::net::Ipv4Addr::UNSPECIFIED.into()))
                .flatten();
            let ips: Vec<_> = [Some(ip), lan_address(ip), ipv4]
                .into_iter()
                .flatten()
                .collect();
            let kept = state_dir.as_deref().and_then(|dir| {
                private_dir(dir)
                    .and_then(|()| seedpipe_httpd::self_signed(Some(dir), &ips))
                    .inspect_err(|e| {
                        eprintln!(
                            "seedpipe: cannot keep the self-signed certificate in {}: {e}; it is new at every start",
                            dir.display()
                        );
                    })
                    .ok()
            });
            let made = match kept {
                Some(made) => made,
                None => seedpipe_httpd::self_signed(None, &ips)
                    .map_err(|e| format!("TLS configuration: {e}"))?,
            };
            pinned = Some((made.fingerprint, made.created));
            Some((listener, made.acceptor))
        }
        (None, None, None, false) => None,
        (_, _, _, true) => {
            return Err(
                "--tls-self-signed needs --https-listen and replaces --tls-cert and --tls-key"
                    .to_owned(),
            );
        }
        _ => return Err("HTTPS requires a listen address, certificate and key".to_owned()),
    };
    // Apps that ask for the token, allowed in the console or with `seedpipe
    // access`; what other devices and origins may do stays as launched.
    let access = pairing_token
        .as_ref()
        .map(|token| Arc::new(seedpipe_httpd::AccessRequests::new(token.as_str())));
    // Pairing codes outlive engine restarts, like the token they stand for.
    let pairing = pairing_token.map(|token| {
        let pairing = seedpipe_httpd::Pairing::new(token);
        let port = https
            .as_ref()
            .and_then(|(l, _)| l.local_addr().ok())
            .map(|a| a.port());
        Arc::new(match (pinned, port) {
            (Some((fingerprint, _)), Some(port)) => {
                pairing.with_pinned_https(port, seedpipe_httpd::fingerprint_hex(&fingerprint))
            }
            _ => pairing,
        })
    });
    #[cfg(feature = "web-ui")]
    let playback_origin = options
        .web_ui_playback_origin
        .or(file.web_ui_playback_origin)
        .or_else(|| public.origin.clone())
        .as_deref()
        .map(seedpipe_httpd::parse_web_playback_origin)
        .transpose()?;
    let http_addr = http.local_addr().map_err(|e| e.to_string())?;
    // Before the address line: callers wait for it, then may signal at once.
    let shutdown = shutdown_signal();
    println!("http://{http_addr}");
    #[cfg(not(feature = "web-ui"))]
    let web_ui = false;
    eprintln!(
        "{}",
        Surfaces {
            console: web_ui,
            lan_control,
            https: https.as_ref().map(|_| remote_https_control),
        }
        .report()
    );
    if let Some(line) = lan_line(http_addr, lan_address(http_addr.ip()), web_ui, lan_control) {
        eprintln!("seedpipe: {line}");
    }
    if lan_control && http_addr.ip().is_loopback() {
        eprintln!(
            "seedpipe: --lan-control has no effect on the loopback listener {http_addr}; listen on the network, e.g. --listen 0.0.0.0:{}",
            http_addr.port()
        );
    }
    if let Some((listener, _)) = &https {
        println!(
            "https://{}",
            listener.local_addr().map_err(|e| e.to_string())?
        );
    }
    // The HTTP listener's network address is in the line above.
    if let Some(addr) = https.as_ref().and_then(|(l, _)| l.local_addr().ok())
        && let Some(hint) = lan_hint("https", addr, lan_address(addr.ip()))
    {
        eprintln!("{hint}");
    }
    if let Some((fingerprint, created)) = pinned {
        eprintln!(
            "seedpipe: HTTPS uses a {} self-signed certificate, SHA-256 fingerprint {}",
            if created { "new" } else { "kept" },
            seedpipe_httpd::fingerprint_colons(&fingerprint)
        );
    }
    #[cfg(all(unix, feature = "mdns"))]
    let _mdns = if options.mdns || file.mdns {
        start_mdns(http_addr, web_ui && lan_control)
    } else {
        None
    };
    // Outside the engine loop: TVs keep one entry and their links across
    // in-place restarts.
    #[cfg(feature = "dlna")]
    let dlna = if options.dlna || file.dlna {
        let secret = match &store {
            Some(store) => Some(playback_secret(store.as_ref())?),
            None => None,
        };
        start_dlna(http_addr, secret.as_deref())
    } else {
        None
    };
    // The console answers the advertised `.local` name too.
    #[cfg(all(unix, feature = "mdns", feature = "web-ui"))]
    let local_name = _mdns.as_ref().map(|mdns| mdns.host().to_owned());
    #[cfg(all(feature = "web-ui", not(all(unix, feature = "mdns"))))]
    let local_name = None;
    // Without a store, console sign-ins outlive engine restarts with this key.
    #[cfg(feature = "web-ui")]
    let session_secret = store
        .is_none()
        .then(seedpipe_httpd::random_secret)
        .flatten();
    // A phone on the LAN can open the console: offer a code to pair it,
    // on a terminal only (a service's log would keep it).
    #[cfg(feature = "web-ui")]
    if web_ui
        && lan_control
        && std::io::IsTerminal::is_terminal(&std::io::stderr())
        && let Some(pairing) = &pairing
        && let Some(ip) = lan_address(http_addr.ip())
        && let Some(issued) = pairing.issue()
    {
        let pinned = issued.https_port.zip(issued.tls_fingerprint.as_deref());
        let url = crate::pair::console_url(ip, http_addr.port(), &issued.code, pinned);
        eprint!(
            "{}",
            crate::pair::show(&url, &issued.code, issued.expires_in_secs, true)
        );
        eprintln!("seedpipe: run `seedpipe pair` for another code");
    }
    // The sockets stay bound across engine restarts: each run serves a duplicate,
    // and connections that arrive in between wait in the backlog.
    let http = http.into_std().map_err(|e| e.to_string())?;
    let https = match https {
        Some((listener, tls)) => Some((listener.into_std().map_err(|e| e.to_string())?, tls)),
        None => None,
    };
    let (lifecycle, mut requested) = watch::channel(Lifecycle::Run);
    let lifecycle = Arc::new(lifecycle);
    let keep_awake = seedpipe::awake::SUPPORTED && !(options.no_keep_awake || file.no_keep_awake);
    // One update check for the daemon's life, across engine restarts; each
    // run turns it on or off as its settings say.
    let update = seedpipe_httpd::update::UpdateCheck::new(defaults.update_check);
    match seedpipe_httpd::update::client(&defaults) {
        Ok(client) => drop(update.spawn(client)),
        Err(e) => {
            eprintln!("seedpipe: no update check over the configured network path: {e}");
            update.unavailable(format!(
                "cannot send HTTP over the configured network path: {e}"
            ));
        }
    }
    let mut shutdown = std::pin::pin!(shutdown);
    loop {
        let mut cfg = defaults.clone();
        // Settings saved from the web console fill in what launch options leave unset.
        if let Some(store) = &store {
            match seedpipe_engine::EngineSettings::load(store.as_ref()) {
                Ok(saved) => saved.apply(&mut cfg, locked),
                Err(e) => eprintln!("seedpipe: ignoring saved engine settings: {e}"),
            }
        }
        cfg.peer_target = peer_limit(cfg.peer_target);
        // Turning the check off holds even when the rest of the saved
        // settings could not be read.
        if let Some(store) = &store
            && !locked.update_check
            && let Some(check) = seedpipe_engine::EngineSettings::saved_update_check(store.as_ref())
        {
            cfg.update_check = check;
        }
        // So does keeping torrents off the public trackers.
        if let Some(store) = &store
            && !locked.public_trackers
            && let Some(public) =
                seedpipe_engine::EngineSettings::saved_public_trackers(store.as_ref())
        {
            cfg.public_trackers = public;
        }
        update.set_enabled(cfg.update_check);
        let engine = match &store {
            Some(store) => {
                let engine = Engine::start_with_store(cfg, store.clone()).await;
                match engine.restore().await {
                    Ok(0) => {}
                    Ok(n) => eprintln!("seedpipe: {n} stored torrent(s)"),
                    Err(e) => eprintln!("seedpipe: could not read stored torrents: {e}"),
                }
                engine
            }
            None => Engine::start(cfg).await,
        };
        let settings = Arc::new(
            seedpipe_httpd::SettingsService::new(
                store.clone(),
                defaults.clone(),
                locked,
                Some(Lifecycle::Restart.hook(&lifecycle)),
            )
            .with_shutdown(Lifecycle::Stop.hook(&lifecycle))
            .with_peer_cap(peer_limit(usize::MAX))
            .with_update_check(update.clone()),
        );
        let router = seedpipe_httpd::with_settings_api(
            seedpipe_httpd::router_with(engine.clone(), auth.clone()),
            engine.clone(),
            auth.clone(),
            settings.clone(),
        );
        let router = match &torrserver {
            Some(config) => seedpipe_httpd::with_torrserver(
                router,
                engine.clone(),
                auth.clone(),
                config.clone(),
            ),
            None => router,
        };
        let router = match &pairing {
            Some(pairing) => {
                seedpipe_httpd::with_pairing_api(router, auth.clone(), pairing.clone())
            }
            None => router,
        };
        let router = match &access {
            Some(access) => {
                seedpipe_httpd::with_access_requests(router, auth.clone(), access.clone())
            }
            None => router,
        };
        // Desktop HLS, for the API and the console alike; a missing worker or
        // GStreamer plugin stops the start, as before.
        #[cfg(all(feature = "web-ui", not(target_os = "android")))]
        let hls = match &options.web_hls {
            Some(worker) => {
                let check = seedpipe_httpd::Hls::start(engine.clone(), worker.clone());
                match check_hls(check, shutdown.as_mut()).await {
                    Some(hls) => Some(hls.map_err(|err| format!("web HLS: {err}"))?),
                    None => {
                        // Asked to stop meanwhile: exit 0, as below.
                        let _ =
                            tokio::time::timeout(Duration::from_secs(5), engine.shutdown()).await;
                        return Ok(());
                    }
                }
            }
            None => None,
        };
        let http_router = router.clone();
        // One console for both listeners: on the HTTPS one too (WEB-6), where
        // a token admits other devices as it does for the API.
        #[cfg(feature = "web-ui")]
        let (http_router, router) = if web_ui {
            let console = seedpipe_httpd::with_web_ui(
                Default::default(),
                engine.clone(),
                auth.clone(),
                seedpipe_httpd::WebUiOptions {
                    network_access: None,
                    #[cfg(not(target_os = "android"))]
                    hls: hls.clone(),
                    token_required: remote_https_control,
                    playback_origin: playback_origin.clone(),
                    store: store.clone(),
                    lan: lan_control,
                    engine_settings: Some(settings),
                    playback_hosts: Some(playback_hosts.clone()),
                    pairing: pairing.clone(),
                    access: access.clone(),
                    local_name: local_name.clone(),
                    session_secret,
                    // Links copied on the HTTPS console point here when
                    // other devices can reach it.
                    http_port: (!http_addr.ip().is_loopback()).then_some(http_addr.port()),
                    update: Some(update.clone()),
                },
            )
            .await
            .map_err(|err| format!("web UI: {err}"))?;
            (http_router.merge(console.clone()), router.merge(console))
        } else {
            (http_router, router)
        };
        #[cfg(all(feature = "web-ui", not(target_os = "android")))]
        let (router, http_router) = match hls {
            Some(hls) => (
                seedpipe_httpd::with_hls(router, hls.clone()),
                seedpipe_httpd::with_hls(http_router, hls),
            ),
            None => (router, http_router),
        };
        let router = seedpipe_httpd::with_profile(router, profile.name());
        let http_router = seedpipe_httpd::with_profile(http_router, profile.name());
        let router = seedpipe_httpd::with_update_check(router, update.clone());
        let http_router = seedpipe_httpd::with_update_check(http_router, update.clone());
        let router = seedpipe_httpd::with_playback_hosts(router, playback_hosts.clone());
        let http_router = seedpipe_httpd::with_playback_hosts(http_router, playback_hosts.clone());
        // The free space `/metrics` reports is the store's directory's.
        let host =
            seedpipe::host::daemon_sampler(state_dir.clone().filter(|_| cfg!(feature = "persist")));
        let router = seedpipe_httpd::with_host_metrics(router, host.clone());
        let http_router = seedpipe_httpd::with_host_metrics(http_router, host);
        let router = seedpipe_httpd::with_cors(router, cors.clone());
        let http_router = seedpipe_httpd::with_cors(http_router, cors.clone());
        let router = seedpipe_httpd::with_public_origin(router, public.clone());
        let http_router = seedpipe_httpd::with_public_origin(http_router, public.clone());
        // Last, so no CORS layer covers it: no web page reads these answers.
        #[cfg(feature = "dlna")]
        let http_router = match &dlna {
            Some((server, _)) => {
                seedpipe_httpd::with_dlna(http_router, engine.clone(), server.clone())
            }
            None => http_router,
        };
        let (stop, rx) = watch::channel(false);
        // Each engine run has its own watcher; the stop below ends it.
        if keep_awake {
            tokio::spawn(seedpipe::awake::while_streaming(engine.clone(), rx.clone()));
        }
        tokio::spawn(seedpipe::host::watch_burst_allowance(
            engine.clone(),
            rx.clone(),
        ));
        let mut listeners = JoinSet::new();
        listeners.spawn(seedpipe_httpd::serve_router(
            // LAN control: the token, not the peer address, decides (it is required).
            if lan_control {
                http_router
            } else {
                seedpipe_httpd::local_control(http_router)
            },
            duplicate(&http)?,
            stopped(rx.clone()),
        ));
        if let Some((listener, tls)) = &https {
            listeners.spawn(seedpipe_httpd::serve_tls_router(
                if remote_https_control {
                    router
                } else {
                    seedpipe_httpd::local_control(router)
                },
                duplicate(listener)?,
                stopped(rx),
                tls.clone(),
            ));
        }
        let next = tokio::select! {
            () = &mut shutdown => Ok(Lifecycle::Stop),
            next = requested.wait_for(|next| *next != Lifecycle::Run) => {
                let next = next.map_or(Lifecycle::Stop, |next| *next);
                // The request that asked for this gets its answer first.
                tokio::time::sleep(LIFECYCLE_GRACE).await;
                Ok(next)
            }
            result = listeners.join_next() => match result {
                Some(Ok(Err(error))) => Err(error.to_string()),
                Some(Err(error)) => Err(error.to_string()),
                _ => Err("an HTTP listener stopped".to_owned()),
            },
        };
        stop.send_replace(true);
        // Streams and listeners stop concurrently within the overall shutdown limit.
        let stopped = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(engine.shutdown(), async {
                while listeners.join_next().await.is_some() {}
            });
        })
        .await;
        match next {
            Ok(Lifecycle::Restart) => {
                stopped.map_err(|_| "restart: the engine did not stop within 5 s".to_owned())?;
                // A stop asked for meanwhile still applies to the next run.
                lifecycle.send_if_modified(|next| {
                    let restart = *next == Lifecycle::Restart;
                    if restart {
                        *next = Lifecycle::Run;
                    }
                    restart
                });
                eprintln!("seedpipe: restarting the engine with the saved settings");
            }
            next => {
                // A stop that was asked for exits 0 even when slow, so a
                // service manager (Restart=on-failure, KeepAlive) leaves it
                // stopped; a failed listener still exits non-zero.
                if stopped.is_err() {
                    eprintln!("seedpipe: the engine did not stop within 5 s; exiting anyway");
                }
                if next.is_ok() {
                    seedpipe_httpd::recent::note_stopped();
                }
                return next.map(|_| ());
            }
        }
    }
}

/// The result of the HLS worker's `check`, or `None` if `shutdown` came first.
/// A check that takes a while says why: nothing is served until it ends.
#[cfg(all(feature = "web-ui", not(target_os = "android")))]
async fn check_hls<T>(
    check: impl Future<Output = std::io::Result<T>>,
    mut shutdown: std::pin::Pin<&mut impl Future<Output = ()>>,
) -> Option<std::io::Result<T>> {
    let mut check = std::pin::pin!(check);
    let mut notice = std::pin::pin!(tokio::time::sleep(Duration::from_secs(3)));
    let mut noticed = false;
    let result = loop {
        tokio::select! {
            biased;
            () = &mut shutdown => return None,
            result = &mut check => break result,
            () = &mut notice, if !noticed => {
                noticed = true;
                eprintln!(
                    "seedpipe: web HLS: waiting for GStreamer to scan its plugins; the first start after installing or upgrading it can take a few minutes"
                );
            }
        }
    };
    // Ctrl-C in a terminal stops the worker too, perhaps before this process
    // sees the signal: that is a stop, not a broken worker.
    if result.is_err()
        && tokio::time::timeout(Duration::from_millis(200), shutdown)
            .await
            .is_ok()
    {
        return None;
    }
    Some(result)
}

/// Lets a running daemon's connections finish answering the request that
/// asked it to restart or stop.
const LIFECYCLE_GRACE: Duration = Duration::from_millis(200);

/// What the API asked a running `serve` to do next; a later, stronger request
/// (stop over restart) replaces a pending one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Lifecycle {
    Run,
    /// Stop the engine and the routers, then start them again with the saved
    /// settings (`POST /api/v1/restart`). The sockets stay bound.
    Restart,
    /// Stop the daemon (`POST /api/v1/shutdown`, `seedpipe stop`).
    Stop,
}

impl Lifecycle {
    /// A hook for the settings API that asks for `self`; it returns at once.
    fn hook(self, lifecycle: &Arc<watch::Sender<Lifecycle>>) -> seedpipe_httpd::Restart {
        let lifecycle = lifecycle.clone();
        Arc::new(move || {
            lifecycle.send_if_modified(|next| {
                let stronger = self > *next;
                if stronger {
                    *next = self;
                }
                stronger
            });
        })
    }
}

/// A tokio listener on a duplicate of `listener`'s socket, for one run of the
/// HTTP server: dropping it leaves the socket bound for the next run.
fn duplicate(listener: &std::net::TcpListener) -> Result<TcpListener, String> {
    listener
        .try_clone()
        .and_then(|duplicate| {
            duplicate.set_nonblocking(true)?;
            TcpListener::from_std(duplicate)
        })
        .map_err(|e| format!("cannot reuse the HTTP listener: {e}"))
}

/// The platform's per-user state directory for seedpipe (none on Android: the app
/// passes its files directory).
pub(crate) fn default_state_dir() -> Option<PathBuf> {
    if cfg!(target_os = "android") {
        None
    } else {
        state_dir_in(&env_path)
    }
}

/// Where `stream` logs while its live status owns the terminal: ~/Library/Logs
/// on macOS, else seedpipe.log beside the daemon's state (the XDG state
/// directory, which the XDG spec names for logs, or %LOCALAPPDATA%).
pub(crate) fn default_log_path() -> Option<PathBuf> {
    log_path_in(&env_path)
}

/// A nonempty environment variable.
fn env_path(key: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(key).filter(|value| !value.is_empty())
}

/// The per-user seedpipe state directory, reading the environment through `var`.
fn state_dir_in(var: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    let home = || var("HOME").map(PathBuf::from);
    if cfg!(target_os = "macos") {
        home().map(|h| h.join("Library/Application Support/seedpipe"))
    } else if cfg!(windows) {
        var("LOCALAPPDATA").map(|p| PathBuf::from(p).join("seedpipe"))
    } else {
        // The XDG spec has relative paths ignored.
        var("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| home().map(|h| h.join(".local/state")))
            .map(|p| p.join("seedpipe"))
    }
}

/// The default log file, reading the environment through `var`.
fn log_path_in(var: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    let dir = if cfg!(target_os = "macos") {
        var("HOME").map(|h| PathBuf::from(h).join("Library/Logs/seedpipe"))
    } else {
        state_dir_in(var)
    };
    Some(dir?.join("seedpipe.log"))
}

/// Open the store in `dir`. An I/O error (unwritable or not a directory) is fatal
/// when the directory was given explicitly (`--state-dir`, `SEEDPIPE_STATE_DIR` or
/// the config file); for the default directory the server runs without a store
/// and `store_error` says why (status, settings and `/metrics` report it).
#[cfg(feature = "persist")]
fn open_store(
    dir: &Path,
    profile: Profile,
    explicit: bool,
    store_error: &mut Option<String>,
) -> Result<Option<Arc<dyn MetaStore>>, String> {
    use seedpipe_persist_redb::{OpenError, RedbStore};
    let path = dir.join("seedpipe.redb");
    // The cache only speeds up the startup read of the records.
    let cache = match profile {
        Profile::Tv => 1 << 20,
        Profile::Desktop => 4 << 20,
    };
    match RedbStore::open_or_reset(&path, cache) {
        Ok((store, moved)) => {
            if let Some(moved) = moved {
                eprintln!(
                    "seedpipe: {} was unreadable; kept as {} and started empty",
                    path.display(),
                    moved.display()
                );
            }
            Ok(Some(Arc::new(store)))
        }
        Err(
            e @ (OpenError::InUse(_) | OpenError::NewerSchema { .. } | OpenError::Format { .. }),
        ) => Err(e.to_string()),
        Err(e) if explicit => Err(format!("cannot open the state store: {e}")),
        Err(e) => {
            tracing::warn!(error = %e, "cannot open the state store; torrents will not survive a restart");
            eprintln!("seedpipe: {e}; torrents will not survive a restart");
            *store_error = Some(e.to_string());
            Ok(None)
        }
    }
}

/// The engine settings saved in the store under `dir`, for `doctor`: `None`
/// when no store is there. Never creates or resets one; fails while a daemon
/// holds it.
#[cfg(feature = "persist")]
pub(crate) fn saved_settings(
    dir: &Path,
) -> Result<Option<seedpipe_engine::EngineSettings>, String> {
    let path = dir.join("seedpipe.redb");
    if !path.is_file() {
        return Ok(None);
    }
    let store =
        seedpipe_persist_redb::RedbStore::open(&path, 1 << 20).map_err(|e| e.to_string())?;
    seedpipe_engine::EngineSettings::load(&store)
        .map(Some)
        .map_err(|e| e.to_string())
}

#[cfg(not(feature = "persist"))]
pub(crate) fn saved_settings(_: &Path) -> Result<Option<seedpipe_engine::EngineSettings>, String> {
    Ok(None)
}

#[cfg(not(feature = "persist"))]
fn open_store(
    _: &Path,
    _: Profile,
    _: bool,
    _: &mut Option<String>,
) -> Result<Option<Arc<dyn MetaStore>>, String> {
    Ok(None)
}

/// For a wildcard listener, the line naming the address other devices use
/// (`lan`), since `0.0.0.0` is not one they can open.
fn lan_hint(scheme: &str, listen: SocketAddr, lan: Option<std::net::IpAddr>) -> Option<String> {
    let lan = lan.filter(|_| listen.ip().is_unspecified())?;
    Some(format!(
        "seedpipe: other devices reach {scheme}://{listen} at {scheme}://{}",
        SocketAddr::new(lan, listen.port())
    ))
}

/// Create `dir` for this user only (0700 on Unix) unless it exists.
fn private_dir(dir: &Path) -> std::io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// The address other devices reach a listener on `listen` at: its own
/// address when bound to one interface, else the source address of the
/// default route; `None` on loopback or without a route.
pub(crate) fn lan_address(listen: std::net::IpAddr) -> Option<std::net::IpAddr> {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, UdpSocket};

    if listen.is_loopback() {
        return None;
    }
    if !listen.is_unspecified() {
        return Some(listen);
    }
    // Connecting a UDP socket sends nothing: it only picks the route's source
    // address. The targets are documentation addresses (RFC 5737, RFC 3849).
    let (bind, probe): (IpAddr, IpAddr) = if listen.is_ipv4() {
        (
            Ipv4Addr::UNSPECIFIED.into(),
            Ipv4Addr::new(192, 0, 2, 1).into(),
        )
    } else {
        (
            Ipv6Addr::UNSPECIFIED.into(),
            Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1).into(),
        )
    };
    let socket = UdpSocket::bind((bind, 0)).ok()?;
    socket.connect((probe, 9)).ok()?;
    let local = socket.local_addr().ok()?.ip();
    (!local.is_unspecified() && !local.is_loopback()).then_some(local)
}

/// Advertise the HTTP listener at `http` (`console`: the web console is on
/// the LAN); a failure is reported and leaves the daemon running without it.
#[cfg(all(unix, feature = "mdns"))]
fn start_mdns(http: SocketAddr, console: bool) -> Option<crate::mdns::Responder> {
    let Some(std::net::IpAddr::V4(ip)) = lan_address(http.ip()) else {
        eprintln!(
            "seedpipe: --mdns needs the HTTP listener on an IPv4 LAN address, e.g. --listen 0.0.0.0:{}",
            http.port()
        );
        return None;
    };
    let advert = crate::mdns::Advert::new(&crate::mdns::hostname(), ip, http.port(), console);
    match crate::mdns::start(advert.clone()) {
        Ok(responder) => {
            eprintln!("seedpipe: advertised on the LAN as {}", advert.url());
            Some(responder)
        }
        Err(e) => {
            eprintln!("seedpipe: cannot advertise with mDNS: {e}");
            None
        }
    }
}

/// Start the DLNA server for the HTTP listener at `http`, its identity and
/// links kept across restarts with `secret` (the stored playback secret); a
/// failure is reported and leaves the daemon running without it.
#[cfg(feature = "dlna")]
fn start_dlna(
    http: SocketAddr,
    secret: Option<&[u8]>,
) -> Option<(Arc<seedpipe_httpd::DlnaServer>, seedpipe_httpd::Ssdp)> {
    let listen = http.ip();
    if listen.is_loopback() || !(listen.is_ipv4() || listen.is_unspecified()) {
        eprintln!(
            "seedpipe: --dlna needs the HTTP listener on an IPv4 LAN address, e.g. --listen 0.0.0.0:{}",
            http.port()
        );
        return None;
    }
    let name = format!("seedpipe on {}", seedpipe::host::machine_name());
    let Some(server) = seedpipe_httpd::DlnaServer::new(&name, secret) else {
        eprintln!("seedpipe: cannot start DLNA: no system randomness for its key");
        return None;
    };
    let server = Arc::new(server);
    // On 0.0.0.0 the LAN address is looked up again as the network changes;
    // discovery waits for one, and for UDP port 1900, and logs while it does.
    let address = move || match listen {
        std::net::IpAddr::V4(ip) if !ip.is_unspecified() => Some(ip),
        _ => match lan_address(std::net::Ipv4Addr::UNSPECIFIED.into()) {
            Some(std::net::IpAddr::V4(ip)) => Some(ip),
            _ => None,
        },
    };
    let ssdp = seedpipe_httpd::start_ssdp(server.clone(), http.port(), address);
    eprintln!(
        "seedpipe: DLNA media server \"{name}\" on port {}{}; any device on the LAN can browse and play the library",
        http.port(),
        match address() {
            Some(ip) => format!(" at http://{ip}:{}/dlna/device.xml", http.port()),
            None => " (waiting for a LAN address)".to_owned(),
        }
    );
    Some((server, ssdp))
}

async fn bind(address: SocketAddr) -> Result<TcpListener, String> {
    TcpListener::bind(address)
        .await
        .map_err(|e| format!("cannot listen on {address}: {e}"))
}

async fn stopped(mut rx: watch::Receiver<bool>) {
    let _ = rx.wait_for(|stop| *stop).await;
}

/// Resolves on any request to stop: SIGTERM, SIGINT (Ctrl-C) or SIGHUP (the
/// terminal closed) on Unix; Ctrl-C, Ctrl-Break, closing the console window,
/// logoff or shutdown on Windows. The handlers are registered when this is
/// called, not when the future is first polled, so a signal that arrives right
/// after the caller announced it is ready (serve's address line) still shuts
/// down cleanly instead of killing the process. Call it inside the runtime.
///
/// On Windows, tokio holds the console's close, logoff and shutdown events
/// until the process exits, so the shutdown that follows gets the time Windows
/// allows (about 5 s for a closed window) instead of being cut off at once.
pub(crate) fn shutdown_signal() -> impl std::future::Future<Output = ()> {
    type Wait = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;
    let mut waits: Vec<Wait> = Vec::new();
    // Each listener that registers adds one wait; a failed one is skipped.
    macro_rules! listen {
        ($($listener:expr),+ $(,)?) => {$(
            if let Ok(mut listener) = $listener {
                waits.push(Box::pin(async move {
                    listener.recv().await;
                }));
            }
        )+};
    }
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        listen!(
            signal(SignalKind::terminate()),
            signal(SignalKind::interrupt())
        );
        if !hangup_ignored() {
            listen!(signal(SignalKind::hangup()));
        }
    }
    #[cfg(windows)]
    {
        use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close, ctrl_logoff, ctrl_shutdown};
        listen!(
            ctrl_c(),
            ctrl_break(),
            ctrl_close(),
            ctrl_logoff(),
            ctrl_shutdown()
        );
    }
    async move {
        if waits.is_empty() {
            let _ = tokio::signal::ctrl_c().await;
            return;
        }
        std::future::poll_fn(|cx| {
            if waits
                .iter_mut()
                .any(|wait| wait.as_mut().poll(cx).is_ready())
            {
                std::task::Poll::Ready(())
            } else {
                std::task::Poll::Pending
            }
        })
        .await;
    }
}

/// Whether this process started with SIGHUP ignored, as under `nohup`: the
/// user asked it to outlive the terminal, so a hangup must not stop it.
#[cfg(unix)]
#[allow(unsafe_code)]
fn hangup_ignored() -> bool {
    let mut old = std::mem::MaybeUninit::<libc::sigaction>::zeroed();
    // SAFETY: with a null new action, sigaction only writes the current
    // disposition of SIGHUP into `old`.
    let read = unsafe { libc::sigaction(libc::SIGHUP, std::ptr::null(), old.as_mut_ptr()) } == 0;
    // SAFETY: an all-zero sigaction is valid, and a successful call filled it in.
    read && unsafe { old.assume_init() }.sa_sigaction == libc::SIG_IGN
}

/// The options every daemon client command takes.
#[derive(Args)]
pub(crate) struct RemoteArgs {
    /// HTTP(S) URL of the daemon's management listener.
    ///
    /// Defaults to the config file's client.server, else the address its
    /// listen setting gives, else http://127.0.0.1:7373.
    #[arg(
        long,
        visible_alias = "url",
        value_name = "URL",
        env = "SEEDPIPE_SERVER",
        help_heading = "Daemon connection"
    )]
    pub(crate) server: Option<reqwest::Url>,
    /// Shared management token configured on the daemon.
    ///
    /// Prefer setting SEEDPIPE_TOKEN in the environment or client.token in
    /// the config file. Sending a token requires HTTPS or a loopback HTTP URL,
    /// unless --allow-http is given.
    #[arg(
        long,
        env = "SEEDPIPE_TOKEN",
        hide_env_values = true,
        help_heading = "Daemon connection"
    )]
    pub(crate) token: Option<String>,
    /// Send the token over plain HTTP to a server on another device.
    ///
    /// For a daemon with --lan-control or a TV with Control from network on.
    /// Anyone who can watch the network can read the token, so use it only on a
    /// network you trust.
    #[arg(
        long,
        env = "SEEDPIPE_ALLOW_HTTP",
        value_parser = clap::builder::BoolishValueParser::new(),
        help_heading = "Daemon connection"
    )]
    pub(crate) allow_http: bool,
    /// Read client defaults from this JSON file's "client" section.
    ///
    /// Defaults to SEEDPIPE_CONFIG, else config.json in the per-user config
    /// directory when it exists (see seedpipe config show).
    #[arg(long, value_name = "PATH", help_heading = "Daemon connection")]
    pub(crate) config: Option<PathBuf>,
    /// Print only results: no notices or progress on stderr. Warnings and
    /// errors still print.
    #[arg(short, long, help_heading = "Output")]
    pub(crate) quiet: bool,
}

/// A connection to a daemon: [`RemoteArgs`] with the config file and the
/// defaults applied.
pub(crate) struct Remote {
    server: reqwest::Url,
    token: Option<String>,
    allow_http: bool,
    quiet: bool,
    player: Option<String>,
}

/// `--json` / `--human`: a summary on a terminal, JSON when stdout is piped
/// or redirected (so scripts keep getting JSON).
#[derive(Args)]
pub(crate) struct Output {
    /// Print JSON (the default when stdout is not a terminal). Conflicts with --human.
    #[arg(long, conflicts_with = "human", help_heading = "Output")]
    json: bool,
    /// Print a human-readable torrent summary (the default on a terminal).
    /// Conflicts with --json.
    #[arg(long, help_heading = "Output")]
    human: bool,
}

impl Output {
    fn is_human(&self) -> bool {
        output_is_human(self.json, self.human, std::io::stdout().is_terminal())
    }
}

/// The summary when asked for, or on a terminal unless JSON was asked for.
fn output_is_human(json: bool, human: bool, terminal: bool) -> bool {
    human || (!json && terminal)
}

#[derive(Args)]
pub(crate) struct AddDetails {
    /// Library category (movie, series, music, other, or none).
    #[arg(long, value_name = "CATEGORY", help_heading = "Torrent details")]
    category: Option<TorrentCategory>,
    /// Set a display title. In edit, an empty string clears it.
    #[arg(long, value_name = "TEXT", help_heading = "Torrent details")]
    title: Option<String>,
    /// Set the original-language title. In edit, an empty string clears it.
    #[arg(long, value_name = "TEXT", help_heading = "Torrent details")]
    original_title: Option<String>,
    /// Set the HTTP(S) poster image URL. In edit, an empty string clears it.
    #[arg(long, value_name = "URL", help_heading = "Torrent details")]
    poster_url: Option<String>,
    /// Set the HTTP(S) description page URL. In edit, an empty string clears it.
    #[arg(long, value_name = "URL", help_heading = "Torrent details")]
    description_url: Option<String>,
}

/// The add fields with nothing set.
pub(crate) fn no_details() -> [(&'static str, Option<String>); 5] {
    [
        "category",
        "title",
        "original_title",
        "poster_url",
        "description_url",
    ]
    .map(|key| (key, None))
}

impl AddDetails {
    fn fields(self) -> [(&'static str, Option<String>); 5] {
        [
            (
                "category",
                self.category.map(|category| category.as_str().to_owned()),
            ),
            ("title", self.title),
            ("original_title", self.original_title),
            ("poster_url", self.poster_url),
            ("description_url", self.description_url),
        ]
    }
}

#[derive(serde::Deserialize)]
struct TorrentSummary {
    info_hash: String,
    name: String,
    title: Option<String>,
    original_title: Option<String>,
    #[serde(default)]
    category: TorrentCategory,
    size_bytes: Option<u64>,
    connected_seeders: Option<usize>,
    peers: usize,
    asleep: bool,
    persisted: Option<bool>,
    #[serde(default)]
    temporary: bool,
}

impl TorrentSummary {
    fn print(&self) {
        let state = if self.asleep { " (asleep)" } else { "" };
        let persistence = if self.persisted == Some(false) {
            " (save pending)"
        } else if self.temporary {
            " (temporary)"
        } else {
            ""
        };
        let title = self.title.as_deref().unwrap_or(&self.name);
        let original = self
            .original_title
            .as_deref()
            .filter(|value| *value != title)
            .map(|value| format!(" ({value:?})"))
            .unwrap_or_default();
        let size = self
            .size_bytes
            .map(crate::units::size)
            .unwrap_or_else(|| "size unavailable".to_owned());
        let seeders = self
            .connected_seeders
            .map(|count| format!(" · {count} connected seeders"))
            .unwrap_or_default();
        println!(
            "{}  {title:?}{original}  {} · {size} · {} peers{seeders}{state}{persistence}",
            self.info_hash,
            self.category.label(),
            self.peers
        );
    }
}

/// One entry of `GET /api/v1/torrents/{ih}/files`, as `seedpipe files` shows
/// it and `seedpipe play` picks from it.
#[derive(serde::Deserialize)]
pub(crate) struct FileRow {
    pub(crate) index: usize,
    pub(crate) path: Vec<String>,
    pub(crate) bytes: u64,
    pub(crate) resume_offset: Option<u64>,
    pub(crate) resume_position_ms: Option<u64>,
    #[serde(default)]
    pub(crate) resume_estimated: bool,
    #[serde(default)]
    pub(crate) resume_finished: bool,
    /// Absent from older servers: then every mark counts.
    pub(crate) resume_in_progress: Option<bool>,
    /// Watched to the end, sticky until forgotten or unmarked.
    #[serde(default)]
    pub(crate) watched: bool,
    /// When the mark was saved, in Unix seconds.
    #[serde(default)]
    pub(crate) resume_at: Option<u64>,
    #[serde(default)]
    pub(crate) duration_ms: Option<u64>,
}

impl FileRow {
    /// Whether the file stopped part-way and is worth resuming: the server's
    /// verdict, or for an older server any mark not finished.
    pub(crate) fn in_progress(&self) -> bool {
        self.resume_in_progress.unwrap_or(
            !self.resume_finished
                && (self.resume_offset.is_some() || self.resume_position_ms.is_some()),
        )
    }
}

/// `INDEX  SIZE  RESUME  PATH` lines; the resume column is a time when one is
/// known (`~` when estimated from the byte offset and the file's duration),
/// else how far into the file (by bytes) the last stream got; `watched` once
/// finished or marked watched (`watched 12:34` while it is being watched
/// again), and `-` for a mark not worth resuming (the Continue watching
/// rule).
fn file_table(files: &[FileRow]) -> String {
    if files.is_empty() {
        return "No files.\n".to_owned();
    }
    let rows: Vec<[String; 4]> = files
        .iter()
        .map(|f| {
            let resume = match (f.resume_position_ms, f.resume_offset) {
                _ if f.resume_finished => "watched".to_owned(),
                _ if f.resume_in_progress == Some(false) => "-".to_owned(),
                (Some(ms), _) if f.resume_estimated => format!("~{}", clock(ms)),
                (Some(ms), _) => clock(ms),
                (None, Some(offset)) if f.bytes > 0 => {
                    format!("{}%", offset.saturating_mul(100) / f.bytes)
                }
                _ => "-".to_owned(),
            };
            let resume = match resume.as_str() {
                _ if !f.watched || resume == "watched" => resume,
                "-" => "watched".to_owned(),
                _ => format!("watched {resume}"),
            };
            [
                f.index.to_string(),
                crate::units::size(f.bytes),
                resume,
                f.path.join("/"),
            ]
        })
        .collect();
    let width = |i: usize| rows.iter().map(|r| r[i].len()).max().unwrap_or(0).max(5);
    let (w0, w1, w2) = (width(0), width(1), width(2).max(6));
    let mut out = format!(
        "{:>w0$}  {:>w1$}  {:>w2$}  PATH\n",
        "INDEX", "SIZE", "RESUME"
    );
    for [index, size, resume, path] in rows {
        out.push_str(&format!(
            "{index:>w0$}  {size:>w1$}  {resume:>w2$}  {path}\n"
        ));
    }
    out
}

/// One entry of `GET /api/v1/resume`, as `seedpipe resume` shows it.
#[derive(serde::Deserialize)]
struct ResumeRow {
    info_hash: String,
    file_index: u32,
    display_title: String,
    #[serde(default)]
    torrent_files: usize,
    #[serde(default)]
    file_name: String,
    resume_position_ms: Option<u64>,
    #[serde(default)]
    resume_estimated: bool,
    duration_ms: Option<u64>,
    percent: Option<u8>,
}

/// `INFO HASH  FILE  RESUME  TITLE` lines, newest first; the resume column is
/// `time / duration` when known (`~` when estimated from the byte offset),
/// else how far in by bytes. A multi-file torrent's title names the file.
fn resume_table(rows: &[ResumeRow]) -> String {
    if rows.is_empty() {
        return "Nothing to continue watching.\n".to_owned();
    }
    let rows: Vec<[String; 4]> = rows
        .iter()
        .map(|r| {
            let tilde = if r.resume_estimated { "~" } else { "" };
            let resume = match (r.resume_position_ms, r.duration_ms, r.percent) {
                (Some(at), Some(total), _) => format!("{tilde}{} / {}", clock(at), clock(total)),
                (Some(at), None, _) => format!("{tilde}{}", clock(at)),
                (None, _, Some(percent)) => format!("{percent}%"),
                _ => "-".to_owned(),
            };
            let title = if r.torrent_files > 1 && !r.file_name.is_empty() {
                format!("{} · {}", r.display_title, r.file_name)
            } else {
                r.display_title.clone()
            };
            [r.info_hash.clone(), r.file_index.to_string(), resume, title]
        })
        .collect();
    let width = |i: usize, min: usize| {
        rows.iter()
            .map(|r| r[i].chars().count())
            .max()
            .unwrap_or(0)
            .max(min)
    };
    let (w0, w1, w2) = (width(0, 9), width(1, 4), width(2, 6));
    let mut out = format!(
        "{:<w0$}  {:>w1$}  {:>w2$}  TITLE\n",
        "INFO HASH", "FILE", "RESUME"
    );
    for [hash, file, resume, title] in rows {
        out.push_str(&format!(
            "{hash:<w0$}  {file:>w1$}  {resume:>w2$}  {title}\n"
        ));
    }
    out
}

/// Milliseconds as `h:mm:ss` (or `m:ss` under an hour).
pub(crate) fn clock(ms: u64) -> String {
    let s = ms / 1000;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

impl Output {
    fn print_torrent(&self, body: &str) -> Result<(), String> {
        if self.is_human() {
            serde_json::from_str::<TorrentSummary>(body)
                .map_err(|e| e.to_string())?
                .print();
        } else {
            println!("{body}");
        }
        Ok(())
    }
}

impl Remote {
    pub(crate) fn new(settings: crate::config::ClientSettings, quiet: bool) -> Self {
        Self {
            server: settings.server.0,
            token: settings.token.0,
            allow_http: settings.allow_http.0,
            quiet,
            player: settings.player.0,
        }
    }

    pub(crate) fn server(&self) -> &reqwest::Url {
        &self.server
    }

    pub(crate) fn has_token(&self) -> bool {
        self.token.is_some()
    }

    /// `--quiet`: no notices or progress on stderr.
    pub(crate) fn quiet(&self) -> bool {
        self.quiet
    }

    /// The config file's `client.player`, `play --exec`'s default.
    pub(crate) fn player(&self) -> Option<&str> {
        self.player.as_deref()
    }

    /// `seedpipe add`. A magnet whose metadata is still being fetched answers
    /// 503 with Retry-After: the request is repeated until the torrent is
    /// registered, the daemon gives up (504), or [`ADD_PATIENCE`] runs out.
    pub(crate) async fn add(
        &self,
        link: String,
        details: AddDetails,
        temporary: bool,
        output: Output,
    ) -> Result<(), Failure> {
        let body = self.register(&link, details.fields(), temporary).await?;
        Ok(output.print_torrent(&body)?)
    }

    /// Register a torrent from `source` (see [`crate::source`]) with the
    /// details in `fields`, and return the daemon's summary. With `temporary`
    /// a new torrent is not kept; one that stays in the library is reported.
    pub(crate) async fn register(
        &self,
        source: &str,
        fields: [(&'static str, Option<String>); 5],
        temporary: bool,
    ) -> Result<String, Failure> {
        let client = Self::client()?;
        let crate::source::Source { link: parsed, text } =
            crate::source::read(source, None).await?;
        // A magnet goes as JSON with the details; a .torrent as its bytes.
        let json = match parsed {
            Link::Magnet { .. } => {
                let mut payload = serde_json::Map::new();
                payload.insert("link".to_owned(), text.unwrap_or_default().into());
                for (key, value) in &fields {
                    if let Some(value) = value {
                        payload.insert((*key).to_owned(), value.clone().into());
                    }
                }
                if temporary {
                    payload.insert("temporary".to_owned(), true.into());
                }
                serde_json::Value::Object(payload).to_string()
            }
            Link::Torrent(_) => String::new(),
        };
        let build = || -> Result<reqwest::RequestBuilder, String> {
            let request = self.request_with_client(&client, reqwest::Method::POST, TORRENTS)?;
            Ok(match &parsed {
                Link::Torrent(bytes)
                    if temporary || fields.iter().any(|(_, value)| value.is_some()) =>
                {
                    let form = reqwest::multipart::Form::new().part(
                        "torrent",
                        reqwest::multipart::Part::bytes(bytes.clone()).file_name("upload.torrent"),
                    );
                    let form = fields.iter().fold(form, |form, (name, value)| match value {
                        Some(value) => form.text(*name, value.clone()),
                        None => form,
                    });
                    let form = if temporary {
                        form.text("temporary", "true")
                    } else {
                        form
                    };
                    request.multipart(form)
                }
                Link::Torrent(bytes) => request
                    .header(reqwest::header::CONTENT_TYPE, "application/x-bittorrent")
                    .body(bytes.clone()),
                Link::Magnet { .. } => request
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
                    .body(json.clone()),
            })
        };
        let retry = Retry {
            times: u32::MAX,
            until: Some(std::time::Instant::now() + ADD_PATIENCE),
            notice: Some(
                "the daemon is fetching the torrent's metadata from peers; waiting (up to about a minute)",
            ),
        };
        let (status, body) = self.send_retrying(build, retry).await?;
        if status == reqwest::StatusCode::SERVICE_UNAVAILABLE {
            return Err(Failure::temporary(
                "the daemon is still fetching the torrent's metadata. It registers the torrent if the metadata arrives: check with `seedpipe ls`, or add it again later",
            ));
        }
        if !status.is_success() {
            let mut failure = Failure::response(status, &body);
            // What daemons up to 1.3 answer to a form field they do not know;
            // a current one says it of no form made here.
            if temporary
                && matches!(parsed, Link::Torrent(_))
                && body.contains("expected a v1 magnet")
            {
                failure
                    .message
                    .push_str("; a daemon up to 1.3 cannot add a .torrent file with --temporary");
            }
            return Err(failure);
        }
        if temporary {
            let added: TorrentSummary = serde_json::from_str(&body).map_err(|e| e.to_string())?;
            if !added.temporary {
                eprintln!(
                    "warning: {} stays in the library: it was there already, or the daemon is too old for --temporary (up to 1.3)",
                    added.info_hash
                );
            }
        }
        Ok(body)
    }

    pub(crate) async fn edit(
        &self,
        hash: Id20,
        details: AddDetails,
        output: Output,
    ) -> Result<(), Failure> {
        let fields = details
            .fields()
            .into_iter()
            .filter_map(|(key, value)| {
                value.map(|value| (key.to_owned(), serde_json::Value::String(value)))
            })
            .collect::<serde_json::Map<_, _>>();
        if fields.is_empty() {
            return Err(
                "provide a category, title, original title, poster URL or description URL".into(),
            );
        }
        let request = self
            .request(
                reqwest::Method::PATCH,
                &format!("{TORRENTS}/{}", hash.as_string()),
            )?
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(serde_json::Value::Object(fields).to_string());
        Ok(output.print_torrent(&self.send(request).await?)?)
    }

    pub(crate) async fn list(
        &self,
        category: Option<TorrentCategory>,
        search: Option<String>,
        output: Output,
    ) -> Result<(), Failure> {
        let query = [
            ("category", category.map(TorrentCategory::as_str)),
            ("q", search.as_deref()),
        ];
        let query: Vec<_> = query
            .into_iter()
            .filter_map(|(key, value)| value.map(|value| (key, value)))
            .collect();
        let request = self.request(reqwest::Method::GET, TORRENTS)?.query(&query);
        let body = self.send(request).await?;
        if output.is_human() {
            let summaries: Vec<TorrentSummary> =
                serde_json::from_str(&body).map_err(|e| e.to_string())?;
            if summaries.is_empty() {
                println!("No torrents match.");
            }
            for summary in summaries {
                summary.print();
            }
        } else {
            println!("{body}");
        }
        Ok(())
    }

    /// `seedpipe files`: the daemon's file list, so `playback --file` has an
    /// index without fetching metadata from the swarm again (as `info` would).
    pub(crate) async fn files(&self, hash: Id20, json: bool) -> Result<(), Failure> {
        let path = format!("{TORRENTS}/{}/files", hash.as_string());
        let body = self
            .send(self.request(reqwest::Method::GET, &path)?)
            .await?;
        if json {
            println!("{body}");
            return Ok(());
        }
        let files: Vec<FileRow> = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        print!("{}", file_table(&files));
        Ok(())
    }

    /// `seedpipe resume`: files that stopped part-way, newest first.
    pub(crate) async fn resume_list(&self, limit: u32, json: bool) -> Result<(), Failure> {
        let request = self
            .request(reqwest::Method::GET, RESUME)?
            .query(&[("limit", limit)]);
        let body = self.send(request).await?;
        if json {
            println!("{body}");
            return Ok(());
        }
        let rows: Vec<ResumeRow> = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        print!("{}", resume_table(&rows));
        Ok(())
    }

    /// `seedpipe resume clear HASH FILE`: forget where a file stopped and that it
    /// was watched.
    pub(crate) async fn resume_clear(&self, hash: Id20, file: u32) -> Result<(), Failure> {
        let path = format!("{TORRENTS}/{}/files/{file}/resume", hash.as_string());
        self.send(self.request(reqwest::Method::DELETE, &path)?)
            .await
            .map(|_| ())
    }

    /// `seedpipe status HASH --debug`: the scheduler's plain-text report.
    pub(crate) async fn debug(&self, hash: Id20) -> Result<(), Failure> {
        let path = format!("{TORRENTS}/{}/debug", hash.as_string());
        let body = self
            .send(self.request(reqwest::Method::GET, &path)?)
            .await?;
        print!("{body}");
        if !body.ends_with('\n') {
            println!();
        }
        Ok(())
    }

    /// `seedpipe pair`: ask the daemon for a one-time pairing code and show it
    /// with the console address a phone opens (`url`, else `--server` with a
    /// loopback host replaced by this machine's LAN address).
    #[cfg(feature = "web-ui")]
    pub(crate) async fn pair(&self, url: Option<reqwest::Url>) -> Result<(), Failure> {
        #[derive(serde::Deserialize)]
        struct Issued {
            code: String,
            expires_in_secs: u64,
            https_port: Option<u16>,
            tls_fingerprint: Option<String>,
        }
        let response = self
            .request(reqwest::Method::POST, "/api/v1/pairing")?
            .send()
            .await
            .map_err(|e| self.transport_failure(&e))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e| self.transport_failure(&e))?;
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err("this daemon issues no pairing codes: start serve with a token".into());
        }
        if !status.is_success() {
            return Err(Failure::response(status, &body));
        }
        let issued: Issued = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        let mut page = match url {
            Some(url) => url,
            None if loopback_host(&self.server) => {
                let ip = lan_address(std::net::Ipv4Addr::UNSPECIFIED.into()).ok_or(
                    "this machine has no LAN address; pass the console's address with --console-url",
                )?;
                let mut url = self.server.clone();
                url.set_ip_host(ip)
                    .map_err(|()| "cannot build the console address; pass --console-url")?;
                // A daemon whose HTTP listener is on loopback only (HTTPS on
                // the LAN) has no console a phone can open.
                let port = url.port_or_known_default().unwrap_or(80);
                let reachable = tokio::time::timeout(
                    Duration::from_secs(1),
                    tokio::net::TcpStream::connect((ip, port)),
                )
                .await
                .is_ok_and(|connected| connected.is_ok());
                if !reachable {
                    return Err(format!(
                        "the console is not reachable from the LAN at {url} (is serve listening on loopback only?); listen on the network with --lan-control, or pass the console's address with --console-url"
                    )
                    .into());
                }
                url
            }
            None => self.server.clone(),
        }
        .join("/ui")
        .map_err(|e| e.to_string())?;
        let mut fragment = format!("code={}", issued.code);
        if let (Some(port), Some(fingerprint)) = (issued.https_port, &issued.tls_fingerprint) {
            fragment.push_str(&format!("&https={port}&fp={fingerprint}"));
        }
        page.set_fragment(Some(&fragment));
        if std::io::IsTerminal::is_terminal(&std::io::stderr())
            && let Some(qr) = crate::pair::qr(page.as_str(), crate::status::color())
        {
            eprint!("{qr}");
        }
        print!(
            "{}",
            crate::pair::show(page.as_str(), &issued.code, issued.expires_in_secs, false)
        );
        Ok(())
    }

    /// `seedpipe access`: the apps asking for access, or with `answer` the
    /// number an app shows and whether to allow it.
    pub(crate) async fn access(&self, answer: Option<(u8, bool)>) -> Result<(), Failure> {
        const REQUESTS: &str = "/api/v1/access/requests";
        const OPENS_NETWORK: &str = "allowing an app on another device also turns on Control from network: any device on that network that has the token can then manage seedpipe. The token travels unencrypted, so allow it only on a network you trust";
        #[derive(serde::Deserialize)]
        struct Waiting {
            id: String,
            name: String,
            code: String,
            origin: Option<String>,
            address: Option<String>,
            opens_network: bool,
        }
        let response = self
            .request(reqwest::Method::GET, REQUESTS)?
            .send()
            .await
            .map_err(|e| self.transport_failure(&e))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e| self.transport_failure(&e))?;
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err("this address takes no access requests: start serve with a token, update an older daemon, and on the TV use its plain HTTP address".into());
        }
        if !status.is_success() {
            return Err(Failure::response(status, &body));
        }
        let waiting: Vec<Waiting> = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        let describe = |app: &Waiting| {
            let from = [app.address.as_deref(), app.origin.as_deref()];
            let from: Vec<&str> = from.into_iter().flatten().collect();
            format!("{}  {}  {}", app.code, app.name, from.join("  "))
        };
        let Some((code, allow)) = answer else {
            for app in &waiting {
                println!("{}", describe(app));
            }
            if waiting.iter().any(|app| app.opens_network) {
                eprintln!("seedpipe: {OPENS_NETWORK}");
            }
            if waiting.is_empty() {
                eprintln!("seedpipe: no app is asking for access");
            } else {
                eprintln!(
                    "seedpipe: allow one with `seedpipe access NUMBER` if the app shows the same number"
                );
            }
            return Ok(());
        };
        let Some(app) = waiting.iter().find(|app| app.code == code.to_string()) else {
            return Err(format!(
                "no app is asking for access with the number {code}; `seedpipe access` lists them"
            )
            .into());
        };
        let request = if allow {
            self.request(
                reqwest::Method::POST,
                &format!("{REQUESTS}/{}/allow", app.id),
            )?
        } else {
            self.request(reqwest::Method::DELETE, &format!("{REQUESTS}/{}", app.id))?
        };
        self.send(request).await?;
        println!(
            "{}: {}",
            if allow { "allowed" } else { "denied" },
            describe(app)
        );
        if allow && app.opens_network {
            eprintln!("seedpipe: Control from network is on now");
        }
        Ok(())
    }

    /// `seedpipe stop`: ask the daemon to shut down gracefully, then wait
    /// until it no longer answers (it finishes its streams and saves state
    /// first, within about 5 s).
    pub(crate) async fn stop(&self) -> Result<(), Failure> {
        self.send(self.request(reqwest::Method::POST, "/api/v1/shutdown")?)
            .await?;
        let client = Self::client()?;
        let health = self.server.join("/healthz").map_err(|e| e.to_string())?;
        let deadline = std::time::Instant::now() + STOP_PATIENCE;
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            // While it stops, the socket stays bound but nothing answers (a
            // timeout). Once it has exited, the connect is refused: on Windows
            // only after about 2 s for loopback (the SYN is retried after the
            // reset), so wait longer than that for the refusal to arrive as a
            // connect error rather than a timeout. A reverse proxy in front
            // answers for it with a gateway error.
            match client
                .get(health.clone())
                .timeout(Duration::from_secs(3))
                .send()
                .await
            {
                Err(error) if error.is_connect() || !error.is_timeout() => break,
                Ok(response) if !response.status().is_success() => break,
                _ if std::time::Instant::now() >= deadline => {
                    return Err(Failure::temporary(format!(
                        "the daemon at {} accepted the stop request but still runs after {} s",
                        self.server,
                        STOP_PATIENCE.as_secs()
                    )));
                }
                _ => {}
            }
        }
        eprintln!("seedpipe: the daemon at {} stopped", self.server);
        Ok(())
    }

    pub(crate) async fn remove(&self, hash: Id20) -> Result<(), Failure> {
        self.send(self.request(
            reqwest::Method::DELETE,
            &format!("{TORRENTS}/{}", hash.as_string()),
        )?)
        .await
        .map(|_| ())
    }

    /// `seedpipe playback`: `file` is an index or a unique part of a path.
    pub(crate) async fn playback(
        &self,
        torrent: &str,
        file: Option<&str>,
        ttl: Option<u64>,
        base_url: Option<reqwest::Url>,
        prebuffer: seedpipe_engine::BufferAsk,
    ) -> Result<(), Failure> {
        let hash = self.resolve(torrent, crate::select::Naming::Loose).await?;
        let file = match file {
            None => None,
            Some(sel) => Some(match sel.trim().parse::<u32>() {
                Ok(index) => index,
                Err(_) => {
                    let files = self.file_rows(hash).await?;
                    files[crate::select::pick_file(&files, Some(sel))?].index as u32
                }
            }),
        };
        let warm = Warm {
            ask: prebuffer,
            start_bytes: 0,
            progress: !self.quiet,
            fallback: "printing the link anyway",
        };
        let url = self
            .playback_url(hash, file, ttl, base_url.as_ref(), warm)
            .await?;
        println!("{url}");
        Ok(())
    }

    /// A playback URL for `file` (or the playlist), signed when the daemon
    /// uses a token. Unless `warm.ask` is off, the daemon first buffers that much of
    /// the file from `warm.start_bytes`, and the link is signed afterwards so
    /// its lifetime starts when playback can.
    pub(crate) async fn playback_url(
        &self,
        hash: Id20,
        file: Option<u32>,
        ttl: Option<u64>,
        base_url: Option<&reqwest::Url>,
        warm: Warm,
    ) -> Result<reqwest::Url, Failure> {
        let base = base_url.unwrap_or(&self.server);
        if !matches!(base.scheme(), "http" | "https")
            || base.host_str().is_none()
            || !base.username().is_empty()
            || base.password().is_some()
        {
            return Err("playback base URL must be an HTTP(S) URL without credentials".into());
        }
        let sign = || async {
            let request = self
                .request(
                    reqwest::Method::POST,
                    &format!("{TORRENTS}/{}/playback", hash.as_string()),
                )?
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(serde_json::json!({"file": file, "ttl_seconds": ttl}).to_string());
            #[derive(serde::Deserialize)]
            struct PlaybackLink {
                path: String,
            }
            let link: PlaybackLink =
                serde_json::from_str(&self.send(request).await?).map_err(|e| e.to_string())?;
            if !link.path.starts_with("/stream/") && !link.path.starts_with("/playlist/") {
                return Err(Failure::from(
                    "server did not return a canonical playback path",
                ));
            }
            Ok(base.join(&link.path).map_err(|e| e.to_string())?)
        };
        // Signed first too, so a wrong hash or file fails before any buffering.
        let mut url = sign().await?;
        if let Some(file) = file.filter(|_| crate::buffers(warm.ask)) {
            let path = format!("{TORRENTS}/{}/files/{file}/prebuffer", hash.as_string());
            let client = Self::client()?;
            let created = std::cell::Cell::new(false);
            let outcome = tokio::select! {
                result = self.warm_up(&client, &path, &warm, &created) => Some(result),
                _ = tokio::signal::ctrl_c() => None,
            };
            match outcome {
                Some(Ok(())) => {}
                // Buffering is an optimisation: the link still plays without it.
                Some(Err(detail)) => {
                    eprintln!("buffering unavailable: {detail}; {}", warm.fallback);
                    if created.get() {
                        self.cancel_prebuffer(&client, &path).await;
                    }
                }
                None => {
                    // Best effort: the lease ends the session anyway.
                    self.cancel_prebuffer(&client, &path).await;
                    eprintln!();
                    return Err("interrupted".into());
                }
            }
            // Its lifetime starts now, not before the wait.
            url = sign().await?;
        }
        Ok(url)
    }

    /// Count `hash` as in use every minute, for as long as this is polled: a
    /// player paused for long loses its connection, and the daemon would remove
    /// a temporary torrent 5 minutes later. Best effort.
    pub(crate) async fn hold(&self, hash: Id20) -> std::convert::Infallible {
        let path = format!("{TORRENTS}/{}/playback", hash.as_string());
        let mut every = tokio::time::interval(Duration::from_secs(60));
        loop {
            every.tick().await;
            if let Ok(request) = self.request(reqwest::Method::POST, &path) {
                let request = request
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
                    .body("{}");
                if let Err(error) = self.send(request).await {
                    tracing::debug!(error = %error.message, "cannot hold the torrent");
                }
            }
        }
    }

    /// Best-effort `DELETE` of a prebuffer session (its lease ends it anyway).
    async fn cancel_prebuffer(&self, client: &reqwest::Client, path: &str) {
        if let Ok(request) = self.request_with_client(client, reqwest::Method::DELETE, path) {
            let _ = request.timeout(Duration::from_secs(2)).send().await;
        }
    }

    /// `playback --prebuffer`: start a session, then poll it every second, with
    /// progress on stderr, until it holds its target. `created` is set once the
    /// daemon has accepted the session (so a failure later can cancel it).
    async fn warm_up(
        &self,
        client: &reqwest::Client,
        path: &str,
        warm: &Warm,
        created: &std::cell::Cell<bool>,
    ) -> Result<(), String> {
        #[derive(serde::Deserialize)]
        struct Prebuffer {
            ready_bytes: u64,
            target_bytes: u64,
            percent: u8,
            ready: bool,
            health: String,
            needed_bytes_per_sec: Option<u64>,
            download_bytes_per_sec: u64,
            // Absent from older daemons.
            #[serde(default)]
            asked_bytes: u64,
            #[serde(default)]
            memory_limited: bool,
            // Absent from daemons before Auto.
            #[serde(default)]
            auto: bool,
            #[serde(default)]
            seconds: Option<f64>,
        }
        let seconds = match warm.ask {
            seedpipe_engine::BufferAsk::Auto => serde_json::json!("auto"),
            seedpipe_engine::BufferAsk::Secs(s) => serde_json::json!(s),
        };
        let body_for = |seconds: serde_json::Value| {
            let mut body = serde_json::json!({ "seconds": seconds });
            if warm.start_bytes > 0 {
                body["start_bytes"] = warm.start_bytes.into();
            }
            body.to_string()
        };
        let start_body = std::cell::RefCell::new(body_for(seconds));
        let post = || -> Result<reqwest::RequestBuilder, String> {
            Ok(self
                .request_with_client(client, reqwest::Method::POST, path)?
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(start_body.borrow().clone()))
        };
        let get = || self.request_with_client(client, reqwest::Method::GET, path);
        let parse = |body: &str| serde_json::from_str::<Prebuffer>(body).map_err(|e| e.to_string());
        let start = || async {
            let (mut status, mut body) = self
                .send_retrying(post, Retry::PREBUFFER)
                .await
                .map_err(|failure| failure.message)?;
            if status == reqwest::StatusCode::BAD_REQUEST
                && warm.ask == seedpipe_engine::BufferAsk::Auto
                && body.contains("invalid-prebuffer-request")
            {
                // A daemon from before Auto takes only numbers: its old default.
                start_body.replace(body_for(serde_json::json!(
                    seedpipe_engine::DEFAULT_PREBUFFER_SECS
                )));
                (status, body) = self
                    .send_retrying(post, Retry::PREBUFFER)
                    .await
                    .map_err(|failure| failure.message)?;
            }
            if !status.is_success() {
                // 404 here is a daemon without the endpoint (or the file is gone).
                return Err(response_error(status, &body));
            }
            created.set(true);
            parse(&body)
        };
        let mut progress = crate::status::Progress::new(warm.progress);
        let result = async {
            let mut p = start().await?;
            loop {
                progress.auto(crate::status::auto_label(p.auto, p.seconds));
                progress.update(
                    p.percent.min(100),
                    p.ready_bytes,
                    p.target_bytes,
                    p.download_bytes_per_sec,
                    p.needed_bytes_per_sec,
                    p.health == "too_slow",
                );
                progress.memory(
                    p.memory_limited,
                    p.target_bytes,
                    p.asked_bytes,
                    p.needed_bytes_per_sec,
                );
                if p.ready {
                    return Ok::<(), String>(());
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
                let (status, body) = self
                    .send_retrying(get, Retry::PREBUFFER)
                    .await
                    .map_err(|failure| failure.message)?;
                p = if status == reqwest::StatusCode::NOT_FOUND {
                    // The session ended (its lease, or the daemon slept): start again.
                    created.set(false);
                    start().await?
                } else if status.is_success() {
                    parse(&body)?
                } else {
                    return Err(response_error(status, &body));
                };
            }
        }
        .await;
        progress.finish();
        result
    }

    pub(crate) fn request(
        &self,
        method: reqwest::Method,
        path: &str,
    ) -> Result<reqwest::RequestBuilder, String> {
        self.request_with_client(&Self::client()?, method, path)
    }

    pub(crate) fn client() -> Result<reqwest::Client, String> {
        seedpipe_engine::http_client()
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| e.to_string())
    }

    pub(crate) fn request_with_client(
        &self,
        client: &reqwest::Client,
        method: reqwest::Method,
        path: &str,
    ) -> Result<reqwest::RequestBuilder, String> {
        let endpoint = self.server.join(path).map_err(|e| e.to_string())?;
        if self.token.is_some()
            && !self.allow_http
            && endpoint.scheme() != "https"
            && !loopback_host(&endpoint)
        {
            return Err(
                "refusing to send the token over plain HTTP to another device: anyone on the network could read it. Use HTTPS, or pass --allow-http (SEEDPIPE_ALLOW_HTTP=1) to accept that risk on a trusted network"
                    .into(),
            );
        }
        let request = client.request(method, endpoint);
        Ok(match &self.token {
            Some(token) => request.bearer_auth(token),
            None => request,
        })
    }

    pub(crate) async fn send(&self, request: reqwest::RequestBuilder) -> Result<String, Failure> {
        let response = request
            .send()
            .await
            .map_err(|e| self.transport_failure(&e))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e| self.transport_failure(&e))?;
        if !status.is_success() {
            return Err(Failure::response(status, &body));
        }
        Ok(body)
    }

    /// Send the request `build` makes and return its status and body, retrying a
    /// `503 Service Unavailable` that carries `Retry-After` as `retry` allows.
    async fn send_retrying(
        &self,
        build: impl Fn() -> Result<reqwest::RequestBuilder, String>,
        retry: Retry,
    ) -> Result<(reqwest::StatusCode, String), Failure> {
        let mut retries = 0;
        loop {
            let response = build()?
                .send()
                .await
                .map_err(|e| self.transport_failure(&e))?;
            let status = response.status();
            let wait = retry_after(response.headers()).map(|wait| wait.min(RETRY_AFTER_CAP));
            let body = response
                .text()
                .await
                .map_err(|e| self.transport_failure(&e))?;
            if status == reqwest::StatusCode::SERVICE_UNAVAILABLE
                && retries < retry.times
                && let Some(wait) = wait
                && retry
                    .until
                    .is_none_or(|until| std::time::Instant::now() + wait < until)
            {
                if retries == 0
                    && !self.quiet
                    && let Some(notice) = retry.notice
                {
                    eprintln!("seedpipe: {notice}");
                }
                retries += 1;
                tokio::time::sleep(wait).await;
                continue;
            }
            return Ok((status, body));
        }
    }

    /// A request that got no answer, with every cause in its chain and, when
    /// nothing listens, how to start or find the daemon.
    pub(crate) fn transport_failure(&self, error: &reqwest::Error) -> Failure {
        let mut causes = Vec::new();
        let mut cause = std::error::Error::source(error);
        while let Some(error) = cause {
            let text = error.to_string();
            // hyper's "client error (Connect)" only repeats what the next cause says.
            if !text.starts_with("client error")
                && !causes.iter().any(|seen: &String| seen.contains(&text))
            {
                causes.push(text);
            }
            cause = error.source();
        }
        if error.is_connect() {
            let hint = if loopback_host(&self.server) {
                "Is the daemon running? Start it with `seedpipe serve`."
            } else {
                "Check that the daemon runs there and the address is right (--server or SEEDPIPE_SERVER)."
            };
            let why = if causes.is_empty() {
                error.to_string()
            } else {
                causes.join(": ")
            };
            return Failure {
                message: format!("cannot reach the daemon at {}: {why}\n{hint}", self.server),
                code: EX_UNAVAILABLE,
            };
        }
        let mut message = error.to_string();
        for cause in causes {
            message.push_str(": ");
            message.push_str(&cause);
        }
        Failure {
            message,
            code: if error.is_timeout() { EX_TEMPFAIL } else { 1 },
        }
    }
}

/// `localhost` or a loopback IP address.
pub(crate) fn loopback_host(url: &reqwest::Url) -> bool {
    url.host_str().is_some_and(|host| {
        host.eq_ignore_ascii_case("localhost")
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.to_canonical().is_loopback())
    })
}

/// A failed command: what to tell the user, and the process exit status.
#[derive(Debug)]
pub(crate) struct Failure {
    pub(crate) message: String,
    pub(crate) code: u8,
}

/// Exit status when the daemon cannot be reached (sysexits.h `EX_UNAVAILABLE`).
pub(crate) const EX_UNAVAILABLE: u8 = 69;
/// Exit status for a temporary failure worth retrying later: the daemon is
/// busy or still fetching metadata (sysexits.h `EX_TEMPFAIL`).
pub(crate) const EX_TEMPFAIL: u8 = 75;

impl Failure {
    fn temporary(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: EX_TEMPFAIL,
        }
    }

    /// A failed HTTP answer: temporary for 429, 503 and 504.
    pub(crate) fn response(status: reqwest::StatusCode, body: &str) -> Self {
        let temporary = matches!(
            status,
            reqwest::StatusCode::TOO_MANY_REQUESTS
                | reqwest::StatusCode::SERVICE_UNAVAILABLE
                | reqwest::StatusCode::GATEWAY_TIMEOUT
        );
        Self {
            message: response_error(status, body),
            code: if temporary { EX_TEMPFAIL } else { 1 },
        }
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self { message, code: 1 }
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

/// How long `seedpipe add` waits out a magnet whose metadata is still being
/// fetched: the daemon's 60 s metadata timeout, plus a request's 20 s wait and
/// the retry delays. The daemon answers 504 once it gives up, so this bounds
/// only a daemon that does neither.
const ADD_PATIENCE: Duration = Duration::from_secs(90);
/// How long `seedpipe stop` waits for the daemon to exit: its 5 s shutdown
/// limit, plus the time to finish answering and to flush the store, plus a
/// probe of up to 3 s (a refused loopback connect is slow on Windows).
const STOP_PATIENCE: Duration = Duration::from_secs(15);
/// The longest `Retry-After` wait honoured between retries.
const RETRY_AFTER_CAP: Duration = Duration::from_secs(5);

/// How [`Remote::playback_url`] buffers before it signs the link.
pub(crate) struct Warm {
    /// What to buffer (0 seconds = none).
    pub(crate) ask: seedpipe_engine::BufferAsk,
    /// Where in the file buffering starts (a resume point).
    pub(crate) start_bytes: u64,
    /// Show progress on stderr (warnings show regardless).
    pub(crate) progress: bool,
    /// What happens when buffering fails, for the notice.
    pub(crate) fallback: &'static str,
}

/// When [`Remote::send_retrying`] repeats a `503` with `Retry-After`.
#[derive(Clone, Copy)]
struct Retry {
    /// At most this many retries.
    times: u32,
    /// Only while a retry would start before this.
    until: Option<std::time::Instant>,
    /// Printed to stderr once, at the first retry.
    notice: Option<&'static str>,
}

impl Retry {
    /// Prebuffer requests: a few retries while a stored torrent loads.
    const PREBUFFER: Self = Self {
        times: 5,
        until: None,
        notice: None,
    };
}

/// `Retry-After` as a delay: delta-seconds, or 1 s for an HTTP date.
fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    let value = headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim();
    Some(
        value
            .parse::<u64>()
            .map_or(Duration::from_secs(1), Duration::from_secs),
    )
}

pub(crate) fn response_error(status: reqwest::StatusCode, body: &str) -> String {
    #[derive(serde::Deserialize)]
    struct Details {
        detail: String,
    }
    let detail = serde_json::from_str::<Details>(body)
        .map_or_else(|_| body.trim().to_owned(), |error| error.detail);
    if detail.is_empty() {
        status.to_string()
    } else {
        format!("{status}: {detail}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wildcard_listener_names_its_lan_address() {
        let lan = "192.168.1.5".parse().ok();
        let wildcard: SocketAddr = ([0, 0, 0, 0], 7373).into();
        assert_eq!(
            lan_hint("http", wildcard, lan).as_deref(),
            Some("seedpipe: other devices reach http://0.0.0.0:7373 at http://192.168.1.5:7373")
        );
        assert_eq!(lan_hint("http", wildcard, None), None);
        let bound: SocketAddr = ([192, 168, 1, 5], 8443).into();
        assert_eq!(lan_hint("https", bound, lan), None, "already printed");
    }

    #[test]
    fn listeners_on_one_interface_use_its_address() {
        use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
        let ip: IpAddr = "10.0.0.7".parse().unwrap_or(Ipv4Addr::LOCALHOST.into());
        assert_eq!(lan_address(ip), Some(ip));
        assert_eq!(lan_address(Ipv4Addr::LOCALHOST.into()), None);
        assert_eq!(lan_address(Ipv6Addr::LOCALHOST.into()), None);
        // A wildcard listener reports a routable address, or none offline.
        if let Some(found) = lan_address(Ipv4Addr::UNSPECIFIED.into()) {
            assert!(!found.is_loopback() && !found.is_unspecified());
        }
    }

    #[test]
    fn config_file_takes_limits_and_privacy_keys() {
        let file: FileConfig =
            serde_json::from_str(r#"{"download_limit": 512, "upload_limit": 0}"#)
                .unwrap_or_default();
        assert_eq!(
            (file.download_limit, file.upload_limit),
            (Some(512), Some(0))
        );
        #[cfg(feature = "blocklist")]
        {
            let file: FileConfig =
                serde_json::from_str(r#"{"blocklist": "/etc/seedpipe/list.p2p"}"#)
                    .unwrap_or_default();
            assert_eq!(
                file.blocklist,
                Some(PathBuf::from("/etc/seedpipe/list.p2p"))
            );
        }
        #[cfg(feature = "mse")]
        {
            let file: FileConfig =
                serde_json::from_str(r#"{"encryption": "require"}"#).unwrap_or_default();
            assert_eq!(file.encryption, Some(crate::EncryptionPolicy::Require));
        }
    }

    #[test]
    fn keep_awake_is_on_unless_turned_off() {
        let file: FileConfig = serde_json::from_str("{}").unwrap_or_default();
        assert!(!file.no_keep_awake);
        let file: Result<FileConfig, _> = serde_json::from_str(r#"{"no_keep_awake": true}"#);
        assert!(file.is_ok_and(|f| f.no_keep_awake));
        #[derive(clap::Parser)]
        struct Serve {
            #[command(flatten)]
            options: ServeOptions,
        }
        let parse = |args: &[&str]| {
            <Serve as clap::Parser>::try_parse_from(args).map(|s| s.options.no_keep_awake)
        };
        assert!(matches!(parse(&["serve"]), Ok(false)));
        assert!(matches!(parse(&["serve", "--no-keep-awake"]), Ok(true)));
    }

    #[test]
    fn short_tokens_draw_a_warning_only_when_used_remotely() {
        let none = || None;
        // The TV app's and the pairing codes' XXXX-XXXX is long enough.
        assert!(short_token_warning("AURJ-78DD", true, none).is_none());
        assert!(short_token_warning(&"x".repeat(SHORT_TOKEN), true, none).is_none());
        // Dashes and spaces do not count.
        assert!(short_token_warning("AUR-J78D", true, none).is_some());
        assert!(short_token_warning("AU RJ-78 D", true, none).is_some());
        assert!(short_token_warning("ABC-123", true, none).is_some());
        assert!(short_token_warning("ABC-123", false, none).is_none());
        // Characters, not bytes.
        assert!(short_token_warning(&"é".repeat(SHORT_TOKEN - 1), true, none).is_some());
        // The warning offers the suggestion, or says what shape to use.
        let warning =
            short_token_warning("ABC-123", true, || Some("K7QM-2XRT".to_owned())).unwrap();
        assert!(warning.contains("such as K7QM-2XRT"), "{warning}");
        assert!(
            short_token_warning("ABC-123", true, none)
                .unwrap()
                .contains("XXXX-XXXX")
        );
        // No suggestion is made when no warning is due.
        let asked = std::cell::Cell::new(false);
        let suggest = || {
            asked.set(true);
            None
        };
        assert!(short_token_warning("AURJ-78DD", true, suggest).is_none());
        assert!(!asked.get());
    }

    fn remote(server: &str, token: Option<&str>, allow_http: bool) -> Remote {
        Remote {
            server: server.parse().unwrap(),
            token: token.map(str::to_owned),
            allow_http,
            quiet: false,
            player: None,
        }
    }

    #[test]
    fn plain_http_tokens_need_allow_http_off_loopback() {
        let client = Remote::client().unwrap();
        let get = |r: &Remote| r.request_with_client(&client, reqwest::Method::GET, TORRENTS);
        let lan = "http://192.168.1.50:7373";
        let error = get(&remote(lan, Some("XXXX-XXXX"), false)).err().unwrap();
        assert!(
            error.contains("--allow-http") && error.contains("read it"),
            "{error}"
        );
        assert!(get(&remote(lan, Some("XXXX-XXXX"), true)).is_ok());
        assert!(
            get(&remote(lan, None, false)).is_ok(),
            "no token, nothing to leak"
        );
        for local in [
            "http://127.0.0.1:7373",
            "http://localhost:7373",
            "http://[::1]:7373",
        ] {
            assert!(get(&remote(local, Some("t"), false)).is_ok(), "{local}");
        }
        assert!(get(&remote("https://seedbox.example:8443", Some("t"), false)).is_ok());
    }

    /// X12: at most one egress, from the flags or the config file, never an
    /// empty interface name or the unspecified address.
    #[cfg(feature = "proxy")]
    #[test]
    fn one_egress_from_flags_or_the_config_file() {
        use clap::Parser;
        use seedpipe_wire::Egress;
        assert_eq!(egress(None, None, None), Ok(None));
        let proxy = egress(Some("socks5://me:secret@127.0.0.1:9050".into()), None, None)
            .unwrap()
            .unwrap();
        assert_eq!(proxy.to_string(), "SOCKS5 proxy 127.0.0.1:9050");
        assert!(egress(Some("http://127.0.0.1:8080".into()), None, None).is_err());
        assert!(egress(Some("socks5://h".into()), Some("tun0".into()), None).is_err());
        assert!(egress(None, Some(String::new()), None).is_err());
        assert!(egress(None, None, Some([0, 0, 0, 0].into())).is_err());
        assert_eq!(
            egress(None, None, Some([10, 8, 0, 2].into())),
            Ok(Some(Egress::Address([10, 8, 0, 2].into())))
        );
        #[cfg(not(windows))]
        assert_eq!(
            egress(None, Some("tun0".into()), None),
            Ok(Some(Egress::Interface("tun0".into())))
        );
        let file: FileConfig =
            serde_json::from_str(r#"{"proxy":"socks5://127.0.0.1","bind_address":"10.8.0.2"}"#)
                .unwrap();
        assert!(egress(file.proxy, file.bind_interface, file.bind_address).is_err());

        #[derive(clap::Parser)]
        struct Cli {
            #[command(flatten)]
            serve: ServeOptions,
        }
        let parsed = Cli::try_parse_from([
            "t",
            "--proxy",
            "socks5://127.0.0.1",
            "--bind-address",
            "::1",
        ]);
        assert!(parsed.is_err(), "a proxy and a bound address conflict");
        let parsed = Cli::try_parse_from(["t", "--bind-interface", "tun0"]).unwrap();
        assert_eq!(parsed.serve.egress.bind_interface.as_deref(), Some("tun0"));
    }

    /// A build without the `proxy` feature still reads the egress flags,
    /// environment variables and config keys, and refuses them rather than
    /// sending the traffic directly.
    #[test]
    fn egress_settings_are_read_in_every_build() {
        use clap::{CommandFactory, Parser};
        #[derive(clap::Parser)]
        struct Cli {
            #[command(flatten)]
            serve: ServeOptions,
        }
        let command = Cli::command();
        for (id, env) in [
            ("proxy", "SEEDPIPE_PROXY"),
            ("bind_interface", "SEEDPIPE_BIND_INTERFACE"),
            ("bind_address", "SEEDPIPE_BIND_ADDRESS"),
        ] {
            let arg = command.get_arguments().find(|a| a.get_id() == id);
            assert_eq!(
                arg.and_then(|a| a.get_env()).and_then(|e| e.to_str()),
                Some(env)
            );
        }
        let parsed = Cli::try_parse_from(["t", "--bind-address", "10.8.0.2"]).unwrap();
        let file: FileConfig = serde_json::from_str(r#"{"proxy":"socks5://127.0.0.1"}"#).unwrap();
        let from_file = EgressArgs {
            proxy: file.proxy,
            ..EgressArgs::default()
        };
        for args in [parsed.serve.egress, from_file] {
            let mut cfg = EngineConfig::default();
            let applied = args.apply(&mut cfg);
            #[cfg(feature = "proxy")]
            assert!(applied.is_ok() && cfg.egress.is_some());
            #[cfg(not(feature = "proxy"))]
            assert!(applied.unwrap_err().contains("proxy cargo feature"));
        }
        let mut cfg = EngineConfig::default();
        assert_eq!(EgressArgs::default().apply(&mut cfg), Ok(()));
    }

    #[test]
    fn allow_http_flag_and_environment() {
        use clap::{CommandFactory, Parser};
        #[derive(clap::Parser)]
        struct Cli {
            #[command(flatten)]
            remote: RemoteArgs,
        }
        let parsed = Cli::try_parse_from(["t", "--allow-http"]).unwrap();
        assert!(parsed.remote.allow_http);
        let command = Cli::command();
        let arg = command
            .get_arguments()
            .find(|arg| arg.get_id() == "allow_http")
            .unwrap();
        assert_eq!(
            arg.get_env(),
            Some(std::ffi::OsStr::new("SEEDPIPE_ALLOW_HTTP"))
        );
    }

    #[cfg(feature = "web-ui")]
    #[test]
    fn web_ui_flags_resolve_to_an_override() {
        use clap::Parser;
        #[derive(clap::Parser)]
        struct Cli {
            #[command(flatten)]
            serve: ServeOptions,
        }
        let flag = |args: &[&str]| {
            Cli::try_parse_from(std::iter::once("t").chain(args.iter().copied()))
                .map(|cli| cli.serve.web_ui_flag())
        };
        assert_eq!(flag(&["--web-ui"]).unwrap(), Some(true));
        assert_eq!(flag(&["--no-web-ui"]).unwrap(), Some(false));
        assert!(
            flag(&["--web-ui", "--no-web-ui"]).is_err(),
            "the two conflict"
        );
    }

    /// CDX-6: `--idle-unload` and the `idle_unload` key set the engine's idle
    /// unload delay in minutes; 0 keeps loaded torrents.
    #[test]
    fn idle_unload_flag_and_file_key() {
        use clap::Parser;
        #[derive(clap::Parser)]
        struct Cli {
            #[command(flatten)]
            serve: ServeOptions,
        }
        let flag = |args: &[&str]| {
            Cli::try_parse_from(std::iter::once("t").chain(args.iter().copied()))
                .unwrap()
                .serve
                .idle_unload
        };
        assert_eq!(flag(&["--idle-unload", "5"]), Some(5));
        let hard = Cli::try_parse_from(["t", "--stall-hard-limit", "120"]).unwrap();
        assert_eq!(hard.serve.stall_hard_limit, Some(120));
        assert!(Cli::try_parse_from(["t", "--stall-hard-limit", "10"]).is_err());
        let file: FileConfig = serde_json::from_str(r#"{"stall_hard_limit": 120}"#).unwrap();
        assert_eq!(file.stall_hard_limit, Some(120));
        let path = Path::new("c.json");
        assert!(check_config(path, br#"{"stall_hard_limit": 11}"#).is_ok());
        assert!(Cli::try_parse_from(["t", "--peers", "0"]).is_err());
        assert!(
            check_config(path, br#"{"stall_hard_limit": 10}"#).is_err(),
            "the file key has the flag's minimum"
        );
        assert_eq!(
            EngineConfig::default().sched.stall_hard_limit,
            seedpipe_types::ticks::secs(300),
            "the user guide's default"
        );
        let file: FileConfig = serde_json::from_str(r#"{"idle_unload": 0}"#).unwrap();
        assert_eq!(file.idle_unload, Some(0));
        assert_eq!(idle_unload(5), Some(Duration::from_secs(300)));
        assert_eq!(idle_unload(0), None);
        assert_eq!(
            EngineConfig::default().idle_unload,
            Some(Duration::from_secs(30 * 60)),
            "the user guide's default"
        );
    }

    #[test]
    fn keep_warm_comes_from_the_flag_the_environment_or_the_file() {
        use clap::Parser;
        #[derive(clap::Parser)]
        struct Cli {
            #[command(flatten)]
            serve: ServeOptions,
        }
        let parse = |args: &[&str]| {
            Cli::try_parse_from(std::iter::once("t").chain(args.iter().copied()))
                .map(|cli| cli.serve.keep_warm)
        };
        let command = <Cli as clap::CommandFactory>::command();
        let arg = command
            .get_arguments()
            .find(|arg| arg.get_id() == "keep_warm")
            .unwrap();
        assert_eq!(
            arg.get_env(),
            Some(std::ffi::OsStr::new("SEEDPIPE_KEEP_WARM"))
        );
        assert_eq!(parse(&["--keep-warm", "0"]).unwrap(), Some(0));
        assert_eq!(parse(&["--keep-warm", "60"]).unwrap(), Some(60));
        assert!(parse(&["--keep-warm", "-1"]).is_err());
        let file: FileConfig = serde_json::from_str(r#"{"keep_warm": 30}"#).unwrap();
        assert_eq!(file.keep_warm, Some(30));
        let default = Duration::from_secs(300);
        assert_eq!(keep_warm(None, None, default), default);
        assert_eq!(keep_warm(None, Some(30), default), Duration::from_secs(30));
        assert_eq!(
            keep_warm(Some(0), Some(30), default),
            Duration::ZERO,
            "the flag wins"
        );
    }

    #[test]
    fn lan_control_flags_resolve_to_an_override() {
        use clap::Parser;
        #[derive(clap::Parser)]
        struct Cli {
            #[command(flatten)]
            serve: ServeOptions,
        }
        let flag = |args: &[&str]| {
            Cli::try_parse_from(std::iter::once("t").chain(args.iter().copied()))
                .map(|cli| cli.serve.lan_control_flag())
        };
        let command = <Cli as clap::CommandFactory>::command();
        let arg = command
            .get_arguments()
            .find(|arg| arg.get_id() == "lan_control")
            .unwrap();
        assert_eq!(
            arg.get_env(),
            Some(std::ffi::OsStr::new("SEEDPIPE_LAN_CONTROL"))
        );
        if std::env::var_os("SEEDPIPE_LAN_CONTROL").is_none() {
            assert_eq!(flag(&[]).unwrap(), None, "the config file decides");
        }
        assert_eq!(flag(&["--lan-control"]).unwrap(), Some(true));
        assert_eq!(flag(&["--lan-control=0"]).unwrap(), Some(false));
        assert_eq!(flag(&["--lan-control=yes"]).unwrap(), Some(true));
        assert_eq!(flag(&["--no-lan-control"]).unwrap(), Some(false));
        assert_eq!(
            flag(&["--lan-control", "--no-lan-control"]).unwrap(),
            Some(false)
        );
        assert_eq!(
            flag(&["--no-lan-control", "--lan-control"]).unwrap(),
            Some(false),
            "--no-lan-control wins"
        );
    }

    fn env(key: &str) -> Option<std::ffi::OsString> {
        match key {
            "HOME" => Some("/home/me".into()),
            "XDG_STATE_HOME" => Some("/xdg/state".into()),
            "LOCALAPPDATA" => Some(r"C:\Users\me\AppData\Local".into()),
            _ => None,
        }
    }

    #[test]
    fn logs_go_to_the_platform_log_directory() {
        let want = if cfg!(target_os = "macos") {
            PathBuf::from("/home/me/Library/Logs/seedpipe")
        } else if cfg!(windows) {
            PathBuf::from(r"C:\Users\me\AppData\Local").join("seedpipe")
        } else {
            PathBuf::from("/xdg/state/seedpipe")
        };
        assert_eq!(log_path_in(&env), Some(want.join("seedpipe.log")));
        assert_eq!(log_path_in(&|_| None), None);
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn xdg_state_home_must_be_absolute() {
        let relative = |key: &str| match key {
            "XDG_STATE_HOME" => Some("relative/state".into()),
            other => env(other),
        };
        assert_eq!(
            state_dir_in(&relative),
            Some(PathBuf::from("/home/me/.local/state/seedpipe"))
        );
        assert_eq!(
            log_path_in(&relative),
            Some(PathBuf::from("/home/me/.local/state/seedpipe/seedpipe.log"))
        );
    }

    #[test]
    fn a_wildcard_listener_names_its_lan_url() {
        let any: SocketAddr = "0.0.0.0:7373".parse().unwrap();
        let lan = Some(std::net::IpAddr::from([192, 168, 0, 5]));
        assert_eq!(
            lan_line(any, lan, true, true).as_deref(),
            Some(
                "on the network at http://192.168.0.5:7373 (web console http://192.168.0.5:7373/ui)"
            )
        );
        let local_console = lan_line(any, lan, true, false).unwrap_or_default();
        assert!(
            !local_console.contains("/ui") && local_console.contains("--lan-control"),
            "the console refuses other devices without LAN control: {local_console}"
        );
        assert_eq!(
            lan_line(any, lan, false, false).as_deref(),
            Some("on the network at http://192.168.0.5:7373")
        );
        let v6: SocketAddr = "[::]:7373".parse().unwrap();
        let lan6 = Some("fd00::5".parse().unwrap());
        assert_eq!(
            lan_line(v6, lan6, false, true).as_deref(),
            Some("on the network at http://[fd00::5]:7373")
        );
        assert!(
            lan_line(any, None, false, false).is_some_and(|l| l.contains("no network address"))
        );
        assert_eq!(
            lan_line("127.0.0.1:7373".parse().unwrap(), lan, true, true),
            None,
            "loopback is printed already"
        );
        assert_eq!(lan_address(std::net::Ipv4Addr::LOCALHOST.into()), None);
    }

    #[test]
    fn flags_override_the_config_files_no_dht() {
        assert_eq!(
            switch(true, false, true),
            Some(true),
            "--dht beats \"no_dht\": true"
        );
        assert_eq!(switch(false, false, true), Some(false));
        assert_eq!(switch(false, true, false), Some(false));
        assert_eq!(switch(false, false, false), None, "saved settings decide");
        use clap::Parser;
        #[derive(clap::Parser)]
        struct Cli {
            #[command(flatten)]
            serve: ServeOptions,
        }
        assert!(Cli::try_parse_from(["t", "--dht", "--no-dht"]).is_err());
        assert!(
            Cli::try_parse_from(["t", "--peers", "9"]).is_ok_and(|c| c.serve.peers == Some(9)),
            "the old name"
        );
    }

    #[test]
    fn summaries_on_a_terminal_json_when_piped() {
        assert!(output_is_human(false, false, true));
        assert!(!output_is_human(false, false, false), "scripts keep JSON");
        assert!(
            !output_is_human(true, false, true),
            "--json wins on a terminal"
        );
        assert!(
            output_is_human(false, true, false),
            "--human wins in a pipe"
        );
    }

    #[test]
    fn surfaces_report_names_each_surface() {
        let line = Surfaces {
            console: false,
            lan_control: true,
            https: None,
        }
        .report();
        for part in [
            "API on",
            "LAN with the token",
            "web console off",
            "LAN control on",
            "/metrics",
            "HTTPS off",
        ] {
            assert!(line.contains(part), "{line}");
        }
    }

    #[test]
    fn resume_table_shows_newest_first_with_times_or_percent() {
        let rows: Vec<ResumeRow> = serde_json::from_str(
            r#"[
                {"info_hash":"aa","file_index":3,"name":"pack","display_title":"Show",
                 "torrent_files":8,"file_name":"E03.mkv","resume_position_ms":1800000,
                 "resume_estimated":true,"duration_ms":3600000,"percent":50},
                {"info_hash":"bb","file_index":0,"name":"film","display_title":"A Film",
                 "torrent_files":1,"file_name":"film.mkv","resume_position_ms":3723000,
                 "resume_estimated":false,"percent":40},
                {"info_hash":"cc","file_index":12,"name":"x","display_title":"Clip",
                 "torrent_files":1,"file_name":"clip.avi","percent":25}
            ]"#,
        )
        .unwrap();
        let table = resume_table(&rows);
        let lines: Vec<&str> = table.lines().collect();
        assert!(
            lines[0].starts_with("INFO HASH") && lines[0].ends_with("TITLE"),
            "{table}"
        );
        assert!(lines[1].starts_with("aa") && lines[1].contains("~30:00 / 1:00:00"));
        assert!(lines[1].ends_with("Show · E03.mkv"));
        assert!(
            lines[2].contains("1:02:03") && !lines[2].contains('~') && lines[2].ends_with("A Film")
        );
        assert!(lines[3].contains("25%") && lines[3].contains("12") && lines[3].ends_with("Clip"));
        assert_eq!(resume_table(&[]), "Nothing to continue watching.\n");
    }

    #[test]
    fn file_table_shows_index_size_resume_and_path() {
        let files: Vec<FileRow> = serde_json::from_str(
            r#"[
                {"index":0,"path":["Show","E01.mkv"],"bytes":1048576,"stream":"/s",
                 "resume_offset":10,"resume_position_ms":3723000},
                {"index":2,"path":["Show","E02.mkv"],"bytes":1000,"stream":"/s",
                 "resume_offset":250},
                {"index":3,"path":["notes.txt"],"bytes":0,"stream":"/s"},
                {"index":4,"path":["Show","E03.mkv"],"bytes":1000,"stream":"/s",
                 "resume_offset":500,"resume_position_ms":1800000,"resume_estimated":true,
                 "duration_ms":3600000},
                {"index":5,"path":["Show","E04.mkv"],"bytes":1000,"stream":"/s",
                 "resume_offset":990,"resume_position_ms":3564000,"resume_estimated":true,
                 "duration_ms":3600000,"resume_finished":true,"resume_in_progress":false},
                {"index":6,"path":["Show","E05.mkv"],"bytes":1000,"stream":"/s",
                 "resume_offset":5,"resume_position_ms":18000,"resume_estimated":true,
                 "duration_ms":3600000,"resume_finished":false,"resume_in_progress":false},
                {"index":7,"path":["Show","E06.mkv"],"bytes":1000,"stream":"/s",
                 "watched":true,"watched_at":1700000000},
                {"index":8,"path":["Show","E07.mkv"],"bytes":1000,"stream":"/s",
                 "resume_offset":100,"resume_position_ms":600000,"resume_in_progress":true,
                 "watched":true,"watched_at":1700000000}
            ]"#,
        )
        .unwrap();
        let table = file_table(&files);
        assert!(
            table
                .lines()
                .nth(5)
                .is_some_and(|l| l.contains("watched") && l.ends_with("E04.mkv")),
            "{table}"
        );
        assert!(
            table
                .lines()
                .nth(6)
                .is_some_and(|l| l.contains(" - ") && l.ends_with("E05.mkv")),
            "{table}"
        );
        // Watched sticks without a mark, and shows beside a rewatch in progress.
        assert!(
            table
                .lines()
                .nth(7)
                .is_some_and(|l| l.contains(" watched ") && l.ends_with("E06.mkv")),
            "{table}"
        );
        assert!(
            table
                .lines()
                .nth(8)
                .is_some_and(|l| l.contains("watched 10:00") && l.ends_with("E07.mkv")),
            "{table}"
        );
        let lines: Vec<&str> = table.lines().collect();
        assert!(lines[0].starts_with("INDEX") && lines[0].ends_with("PATH"));
        assert!(lines[1].contains("1:02:03") && lines[1].ends_with("Show/E01.mkv"));
        assert!(lines[2].trim_start().starts_with('2') && lines[2].contains("25%"));
        assert!(lines[3].contains(" - ") && lines[3].ends_with("notes.txt"));
        assert!(lines[4].contains("~30:00") && lines[4].ends_with("E03.mkv"));
        assert!(!lines[1].contains('~'));
        assert_eq!(clock(59_999), "0:59");
    }
}
