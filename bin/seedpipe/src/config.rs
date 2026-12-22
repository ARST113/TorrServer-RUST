//! The config file: where it is found, the `"client"` section the daemon
//! client commands read, and `seedpipe config show`.

use std::{
    ffi::OsString,
    fmt::Write as _,
    net::SocketAddr,
    path::{Path, PathBuf},
};

use clap::ValueEnum;
use serde_json::{Value, json};

use crate::daemon::{Failure, Profile, Remote, RemoteArgs};

/// Where client commands look for the daemon when nothing says otherwise.
pub(crate) const DEFAULT_SERVER: &str = "http://127.0.0.1:7373";

/// The `"client"` section: defaults for the commands that talk to a daemon.
#[derive(Clone, Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct ClientConfig {
    /// The daemon's URL, as `--server` takes it.
    pub(crate) server: Option<String>,
    pub(crate) token: Option<String>,
    pub(crate) allow_http: Option<bool>,
    /// `seedpipe play --exec`'s default.
    pub(crate) player: Option<String>,
}

/// What a client reads from the file: its own section, and the address and
/// token the daemon run from the same file uses. Other keys belong to serve.
#[derive(Default, serde::Deserialize)]
#[serde(default)]
pub(crate) struct ClientView {
    client: ClientConfig,
    listen: Option<SocketAddr>,
    token: Option<String>,
}

/// How the config file was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Found {
    /// `--config`.
    Flag,
    /// `SEEDPIPE_CONFIG`.
    Env,
    /// The platform's per-user location, where it exists.
    Default,
}

impl Found {
    fn label(self) -> &'static str {
        match self {
            Self::Flag => "--config",
            Self::Env => "SEEDPIPE_CONFIG",
            Self::Default => "default location",
        }
    }
}

/// A nonempty environment variable.
fn env(key: &str) -> Option<OsString> {
    std::env::var_os(key).filter(|value| !value.is_empty())
}

/// The platform's per-user config file: `$XDG_CONFIG_HOME/seedpipe` (else
/// `~/.config/seedpipe`), `~/Library/Application Support/seedpipe` on macOS
/// (beside the daemon's state) or `%APPDATA%\seedpipe`, each `config.json`.
/// None on Android, where the app passes its settings.
pub(crate) fn default_path() -> Option<PathBuf> {
    default_path_in(&env)
}

fn default_path_in(var: &dyn Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let home = || var("HOME").map(PathBuf::from);
    let dir = if cfg!(target_os = "android") {
        None
    } else if cfg!(target_os = "macos") {
        home().map(|h| h.join("Library/Application Support/seedpipe"))
    } else if cfg!(windows) {
        var("APPDATA").map(|p| PathBuf::from(p).join("seedpipe"))
    } else {
        // The XDG spec has relative paths ignored.
        var("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| home().map(|h| h.join(".config")))
            .map(|p| p.join("seedpipe"))
    };
    Some(dir?.join("config.json"))
}

/// The config file to read: `flag` (`--config`), else `SEEDPIPE_CONFIG`, else
/// the default path when a file is there.
pub(crate) fn locate(flag: Option<&Path>) -> Option<(PathBuf, Found)> {
    locate_in(flag, &env, &|p: &Path| p.is_file())
}

fn locate_in(
    flag: Option<&Path>,
    var: &dyn Fn(&str) -> Option<OsString>,
    exists: &dyn Fn(&Path) -> bool,
) -> Option<(PathBuf, Found)> {
    if let Some(path) = flag {
        return Some((path.to_owned(), Found::Flag));
    }
    if let Some(path) = var("SEEDPIPE_CONFIG") {
        return Some((PathBuf::from(path), Found::Env));
    }
    default_path_in(var)
        .filter(|p| exists(p))
        .map(|p| (p, Found::Default))
}

/// The file's bytes, with its path in any error.
pub(crate) fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("config {}: {e}", path.display()))
}

fn client_view(path: &Path, bytes: &[u8]) -> Result<ClientView, String> {
    serde_json::from_slice(bytes).map_err(|e| format!("config {}: {e}", path.display()))
}

/// Where an effective client setting came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    /// A command-line option or its environment variable.
    Given,
    /// The file's `"client"` section.
    Client,
    /// The file's own `listen` or `token` (the daemon run from this file).
    Daemon,
    Default,
}

/// The client settings in effect, with where each came from.
pub(crate) struct ClientSettings {
    pub(crate) server: (reqwest::Url, Source),
    pub(crate) token: (Option<String>, Source),
    pub(crate) allow_http: (bool, Source),
    pub(crate) player: (Option<String>, Source),
}

/// Options first, then the file's `"client"` section, then the daemon's own
/// `listen` address (a wildcard one reached over loopback) and, for a
/// loopback server only, its `token`; then the defaults. `client.token` and
/// `client.allow_http` go with `client.server` when it is set: a different
/// server named by an option gets neither. `player` is `SEEDPIPE_PLAYER`.
pub(crate) fn client_settings(
    server: Option<reqwest::Url>,
    token: Option<String>,
    allow_http: bool,
    player: Option<String>,
    file: Option<&ClientView>,
) -> Result<ClientSettings, String> {
    let empty = ClientView::default();
    let file = file.unwrap_or(&empty);
    let client_server = match &file.client.server {
        Some(url) => Some(
            url.parse::<reqwest::Url>()
                .map_err(|e| format!("config: client.server {url:?}: {e}"))?,
        ),
        None => None,
    };
    let server = match (server, &client_server, file.listen) {
        (Some(url), ..) => (url, Source::Given),
        (None, Some(url), _) => (url.clone(), Source::Client),
        (None, None, Some(listen)) => (local_url(listen)?, Source::Daemon),
        (None, None, None) => (default_server()?, Source::Default),
    };
    let loopback = crate::daemon::loopback_host(&server.0);
    // The section's credentials belong to its server.
    let ours = client_server
        .as_ref()
        .is_none_or(|url| url.origin() == server.0.origin());
    let token = match (token, &file.client.token, &file.token) {
        (Some(token), ..) => (Some(token), Source::Given),
        (None, Some(token), _) if ours => (Some(token.clone()), Source::Client),
        (None, _, Some(token)) if loopback => (Some(token.clone()), Source::Daemon),
        _ => (None, Source::Default),
    };
    let allow_http = match (allow_http, file.client.allow_http) {
        (true, _) => (true, Source::Given),
        (false, Some(value)) if ours => (value, Source::Client),
        _ => (false, Source::Default),
    };
    let player = match (player, &file.client.player) {
        (Some(player), _) => (Some(player), Source::Given),
        (None, Some(player)) => (Some(player.clone()), Source::Client),
        (None, None) => (None, Source::Default),
    };
    Ok(ClientSettings {
        server,
        token,
        allow_http,
        player,
    })
}

fn default_server() -> Result<reqwest::Url, String> {
    DEFAULT_SERVER.parse().map_err(|e| format!("{e}"))
}

/// The URL a client on this machine reaches a daemon listening on `listen` by.
fn local_url(listen: SocketAddr) -> Result<reqwest::Url, String> {
    let ip = match listen.ip() {
        std::net::IpAddr::V4(ip) if ip.is_unspecified() => std::net::Ipv4Addr::LOCALHOST.into(),
        std::net::IpAddr::V6(ip) if ip.is_unspecified() => std::net::Ipv6Addr::LOCALHOST.into(),
        ip => ip,
    };
    format!("http://{}", SocketAddr::new(ip, listen.port()))
        .parse()
        .map_err(|e| format!("{e}"))
}

impl RemoteArgs {
    /// The connection these options, the config file and the defaults give.
    pub(crate) fn connect(self) -> Result<Remote, Failure> {
        self.connect_named().map(|(remote, _)| remote)
    }

    /// [`Self::connect`], and whether the daemon's address was named (by an
    /// option, the environment or `client.server`) rather than assumed.
    pub(crate) fn connect_named(self) -> Result<(Remote, bool), Failure> {
        let (settings, _) = self.settings()?;
        let named = matches!(settings.server.1, Source::Given | Source::Client);
        Ok((Remote::new(settings, self.quiet), named))
    }

    /// The effective client settings and the config file they read.
    fn settings(&self) -> Result<(ClientSettings, Option<(PathBuf, Found)>), String> {
        let located = locate(self.config.as_deref());
        let view = match &located {
            Some((path, _)) => Some(client_view(path, &read(path)?)?),
            None => None,
        };
        let settings = client_settings(
            self.server.clone(),
            self.token.clone(),
            self.allow_http,
            env("SEEDPIPE_PLAYER").map(|p| p.to_string_lossy().into_owned()),
            view.as_ref(),
        )?;
        Ok((settings, located))
    }
}

/// The client settings `config show` reports, in order.
const CLIENT_KEYS: [&str; 4] = ["server", "token", "allow_http", "player"];

/// One serve setting `config show` reports: the config key, its environment
/// variable, and its default.
struct Key {
    name: &'static str,
    env: Option<&'static str>,
    default: String,
}

/// serve's settings, in the order `serve --help` shows them.
fn serve_keys(profile: Profile) -> Vec<Key> {
    let cfg = profile.config();
    let key = |name, env, default: &str| Key {
        name,
        env,
        default: default.to_owned(),
    };
    let state_dir = crate::daemon::default_state_dir()
        .map_or_else(|| "none".to_owned(), |p| p.display().to_string());
    let mut keys = vec![
        key("state_dir", Some("SEEDPIPE_STATE_DIR"), &state_dir),
        key("no_state", None, "false"),
        key("listen", Some("SEEDPIPE_LISTEN"), "127.0.0.1:7373"),
        key("https_listen", Some("SEEDPIPE_HTTPS_LISTEN"), "off"),
        key("tls_cert", Some("SEEDPIPE_TLS_CERT"), "none"),
        key("tls_key", Some("SEEDPIPE_TLS_KEY"), "none"),
        key("tls_self_signed", None, "false"),
        key(
            "cache",
            Some("SEEDPIPE_CACHE"),
            &crate::units::size(cfg.cache_bytes),
        ),
        key(
            "cache_burst",
            Some("SEEDPIPE_CACHE_BURST"),
            &if cfg.cache_burst_bytes > cfg.cache_bytes {
                crate::units::size(cfg.cache_burst_bytes)
            } else {
                "off".to_owned()
            },
        ),
        key(
            "peers",
            Some("SEEDPIPE_PEERS"),
            &cfg.peer_target.to_string(),
        ),
        key("profile", Some("SEEDPIPE_PROFILE"), "desktop"),
        key("bt_port", Some("SEEDPIPE_BT_PORT"), "0 (automatic)"),
        key("token", Some("SEEDPIPE_TOKEN"), "none"),
        key("lan_control", Some("SEEDPIPE_LAN_CONTROL"), "false"),
        key("allow_hosts", None, "none"),
        key("cors_origins", None, "none"),
        key("public_origin", None, "the request's Host"),
        key("trust_proxy", None, "false"),
        key("fetch_private", None, "false"),
    ];
    if cfg!(all(unix, feature = "mdns")) {
        keys.push(key("mdns", None, "false"));
    }
    if cfg!(feature = "dlna") {
        keys.push(key("dlna", None, "false"));
    }
    if cfg!(feature = "web-ui") {
        keys.push(key("web_ui", None, "false"));
        keys.push(key("web_ui_playback_origin", None, "the browser's origin"));
    }
    keys.extend([
        key("no_dht", None, "false"),
        key("no_public_trackers", None, "false"),
        key("no_upnp", None, "false"),
        key("no_natpmp", None, "false"),
        key("no_lsd", None, "false"),
        key("proxy", Some("SEEDPIPE_PROXY"), "none"),
        key("bind_interface", Some("SEEDPIPE_BIND_INTERFACE"), "none"),
        key("bind_address", Some("SEEDPIPE_BIND_ADDRESS"), "none"),
        key("stall_timeout", Some("SEEDPIPE_STALL_TIMEOUT"), "30"),
        key("stall_hard_limit", Some("SEEDPIPE_STALL_HARD_LIMIT"), "300"),
        key("idle_unload", Some("SEEDPIPE_IDLE_UNLOAD"), "30"),
        key("keep_warm", Some("SEEDPIPE_KEEP_WARM"), "300"),
        key("no_keep_awake", None, "false"),
        key("no_update_check", None, "false"),
        key(
            "download_limit",
            Some("SEEDPIPE_DOWNLOAD_LIMIT"),
            "0 (none)",
        ),
        key("upload_limit", Some("SEEDPIPE_UPLOAD_LIMIT"), "0 (none)"),
    ]);
    if cfg!(feature = "blocklist") {
        keys.push(key("blocklist", Some("SEEDPIPE_BLOCKLIST"), "none"));
    }
    if cfg!(feature = "mse") {
        keys.push(key("encryption", Some("SEEDPIPE_ENCRYPTION"), "prefer"));
    }
    keys
}

/// A proxy URL without its user name and password, which `config show` never
/// prints (as serve hides SEEDPIPE_PROXY's value).
fn without_credentials(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => match rest.rsplit_once('@') {
            Some((_, host)) => format!("{scheme}://(credentials)@{host}"),
            None => url.to_owned(),
        },
        None => url.to_owned(),
    }
}

/// A setting's value for display; tokens are never shown.
fn shown(name: &str, value: &Value) -> String {
    match value {
        _ if name == "token" => "(set)".to_owned(),
        Value::String(s) if name == "proxy" => without_credentials(s),
        Value::String(s) => s.clone(),
        Value::Array(items) if items.is_empty() => "none".to_owned(),
        Value::Array(items) => items
            .iter()
            .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
            .collect::<Vec<_>>()
            .join(", "),
        other => other.to_string(),
    }
}

fn source_label(source: Source, flag: &str, env: &str) -> String {
    match source {
        Source::Given => format!("{flag} or {env}"),
        Source::Client => "config file (client)".to_owned(),
        Source::Daemon => "config file (daemon's own)".to_owned(),
        Source::Default => "default".to_owned(),
    }
}

/// `seedpipe config show`: the effective client settings and what `serve`
/// would take from the environment, the config file and the defaults, each
/// with its source.
pub(crate) fn show(args: &RemoteArgs, json: bool) -> Result<(), Failure> {
    let (settings, located) = args.settings()?;
    let file = file_map(located.as_ref())?;
    let report = report(&settings, located.as_ref(), &file, &env);
    if let Some(serve) = report["serve"].as_object()
        && let Some(error) = invalid(serve).into_iter().next()
    {
        return Err(error.into());
    }
    if json {
        println!("{report}");
    } else {
        print!("{}", text(&report));
    }
    Ok(())
}

/// The config file's keys, checked as serve checks them (so a key serve
/// would reject fails here too); empty without a file.
fn file_map(located: Option<&(PathBuf, Found)>) -> Result<serde_json::Map<String, Value>, String> {
    let Some((path, _)) = located else {
        return Ok(serde_json::Map::new());
    };
    let bytes = read(path)?;
    crate::daemon::check_config(path, &bytes)?;
    serde_json::from_slice(&bytes).map_err(|e| format!("config {}: {e}", path.display()))
}

/// What serve would take for each setting short of its own options, as
/// `{"value", "source"}` (see [`serve_map`]), reading the config file
/// `config` (or the one found without it), the environment and the defaults.
pub(crate) fn effective_serve(
    config: Option<&Path>,
) -> Result<serde_json::Map<String, Value>, String> {
    let located = locate(config);
    Ok(serve_map(&file_map(located.as_ref())?, &env))
}

/// A setting of [`serve_map`] that is not a default.
pub(crate) fn given<'a>(serve: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    let entry = serve.get(key)?;
    (entry["source"] != "default")
        .then(|| entry["value"].as_str())
        .flatten()
}

/// The minimum stall timeout and hard limit, as `--stall-timeout` and
/// `--stall-hard-limit` take: above the engine's 10 s watchdog warning.
pub(crate) fn stall_secs(secs: u32) -> Result<(), String> {
    match secs {
        0..11 => Err("must be at least 11 seconds".to_owned()),
        _ => Ok(()),
    }
}

/// The values in `serve` ([`serve_map`]) with which serve would not
/// start, and why. Only what is in effect counts: a value in the config file
/// that the environment replaces is never used.
pub(crate) fn invalid(serve: &serde_json::Map<String, Value>) -> Vec<String> {
    fn number<T: std::str::FromStr<Err: std::fmt::Display>>(v: &str) -> Result<T, String> {
        v.trim().parse().map_err(|e: T::Err| e.to_string())
    }
    fn stall(v: &str) -> Result<(), String> {
        stall_secs(number(v)?)
    }
    fn boolish(v: &str) -> Result<(), String> {
        use clap::builder::TypedValueParser;
        clap::builder::BoolishValueParser::new()
            .parse_ref(&clap::Command::new("serve"), None, std::ffi::OsStr::new(v))
            .map(drop)
            .map_err(|_| "must be true or false".to_owned())
    }
    fn choice<T: clap::ValueEnum>(v: &str) -> Result<(), String> {
        T::from_str(v, false).map(drop).map_err(|_| {
            let names: Vec<String> = T::value_variants()
                .iter()
                .filter_map(T::to_possible_value)
                .map(|value| value.get_name().to_owned())
                .collect();
            format!("must be one of {}", names.join(", "))
        })
    }
    let limit = |v: &str, upload: bool| {
        let kib = Some(number(v)?);
        crate::RateLimitArgs {
            download_limit: kib.filter(|_| !upload),
            upload_limit: kib.filter(|_| upload),
        }
        .check()
    };
    type Check<'a> = &'a dyn Fn(&str) -> Result<(), String>;
    let checks: &[(&str, Check<'_>)] = &[
        ("listen", &|v| number::<SocketAddr>(v).map(drop)),
        ("https_listen", &|v| number::<SocketAddr>(v).map(drop)),
        ("bt_port", &|v| number::<u16>(v).map(drop)),
        ("profile", &choice::<Profile>),
        ("lan_control", &boolish),
        ("cache", &|v| crate::parse_size(v).map(drop)),
        ("cache_burst", &|v| crate::parse_burst(v).map(drop)),
        ("peers", &|v| crate::parse_peers(v).map(drop)),
        ("stall_timeout", &stall),
        ("stall_hard_limit", &stall),
        ("download_limit", &|v| limit(v, false)),
        ("upload_limit", &|v| limit(v, true)),
        ("idle_unload", &|v| number::<u32>(v).map(drop)),
        ("keep_warm", &|v| number::<u32>(v).map(drop)),
        #[cfg(feature = "mse")]
        ("encryption", &choice::<crate::EncryptionPolicy>),
    ];
    checks
        .iter()
        .filter_map(|&(key, check)| {
            let value = given(serve, key)?;
            let error = check(value).err()?;
            let source = serve[key]["source"].as_str().unwrap_or_default();
            Some(format!(
                "{key} = {value:?} ({source}) is not valid: {error}"
            ))
        })
        .collect()
}

fn entry(value: Value, source: String) -> Value {
    json!({ "value": value, "source": source })
}

/// Each serve setting: the environment's value, else the file's, else the
/// default, with where it came from ("default" for a default).
fn serve_map(
    file: &serde_json::Map<String, Value>,
    var: &dyn Fn(&str) -> Option<OsString>,
) -> serde_json::Map<String, Value> {
    let from_env = |key: Option<&str>| key.and_then(var).map(|v| v.to_string_lossy().into_owned());
    let profile = from_env(Some("SEEDPIPE_PROFILE"))
        .or_else(|| {
            file.get("profile")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .and_then(|p| Profile::from_str(&p, true).ok())
        .unwrap_or(Profile::Desktop);
    let mut serve = serde_json::Map::new();
    for key in serve_keys(profile) {
        let (value, source) = if let Some(value) = from_env(key.env) {
            let value = match key.name {
                "token" => "(set)".to_owned(),
                "proxy" => without_credentials(&value),
                _ => value,
            };
            (value, key.env.unwrap_or_default().to_owned())
        } else if let Some(value) = file.get(key.name).filter(|value| !value.is_null()) {
            (shown(key.name, value), "config file".to_owned())
        } else {
            (key.default, "default".to_owned())
        };
        serve.insert(key.name.to_owned(), entry(value.into(), source));
    }
    serve
}

fn report(
    settings: &ClientSettings,
    located: Option<&(PathBuf, Found)>,
    file: &serde_json::Map<String, Value>,
    var: &dyn Fn(&str) -> Option<OsString>,
) -> Value {
    let client = json!({
        "server": entry(
            settings.server.0.as_str().into(),
            source_label(settings.server.1, "--server", "SEEDPIPE_SERVER"),
        ),
        "token": entry(
            if settings.token.0.is_some() { "(set)".into() } else { Value::Null },
            source_label(settings.token.1, "--token", "SEEDPIPE_TOKEN"),
        ),
        "allow_http": entry(
            settings.allow_http.0.into(),
            source_label(settings.allow_http.1, "--allow-http", "SEEDPIPE_ALLOW_HTTP"),
        ),
        "player": entry(
            settings.player.0.clone().map_or(Value::Null, Value::from),
            source_label(settings.player.1, "--exec", "SEEDPIPE_PLAYER"),
        ),
    });
    json!({
        "config_file": located.map(|(path, found)| json!({
            "path": path.display().to_string(),
            "found_by": found.label(),
        })),
        "default_config_path": default_path_in(var).map(|p| p.display().to_string()),
        "client": client,
        "serve": serve_map(file, var),
    })
}

fn text(report: &Value) -> String {
    let mut out = String::new();
    match &report["config_file"] {
        Value::Object(file) => {
            let _ = writeln!(
                out,
                "config file: {} ({})",
                file["path"].as_str().unwrap_or_default(),
                file["found_by"].as_str().unwrap_or_default()
            );
        }
        _ => {
            let _ = writeln!(
                out,
                "config file: none ({} is read when it exists)",
                report["default_config_path"]
                    .as_str()
                    .unwrap_or("no default location")
            );
        }
    }
    let serve: Vec<&str> = serve_keys(Profile::Desktop)
        .iter()
        .map(|k| k.name)
        .collect();
    for (section, title, order) in [
        (
            "client",
            "client (commands that talk to a daemon)",
            CLIENT_KEYS.as_slice(),
        ),
        (
            "serve",
            "serve (options given to serve override these)",
            serve.as_slice(),
        ),
    ] {
        let _ = writeln!(out, "\n{title}");
        let rows: Vec<(&str, String, &str)> = order
            .iter()
            .filter_map(|&key| {
                let row = report[section].get(key)?;
                let value = match &row["value"] {
                    Value::Null => "none".to_owned(),
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                Some((key, value, row["source"].as_str().unwrap_or_default()))
            })
            .collect();
        let width = rows.iter().map(|r| r.0.len()).max().unwrap_or(0);
        let values = rows.iter().map(|r| r.1.chars().count()).max().unwrap_or(0);
        for (key, value, source) in rows {
            let _ = writeln!(out, "  {key:<width$}  {value:<values$}  {source}");
        }
    }
    out.push_str(
        "\nSettings saved from the web console fill in cache, cache_burst, peers, bt_port,\ndht, public_trackers, upnp, natpmp, stall_timeout, download_limit, upload_limit\nand update_check where no option, environment variable or config key sets them; `seedpipe config\nshow --remote` shows a running daemon's.\n",
    );
    out
}

/// `seedpipe config show --remote`: the daemon's engine settings, running,
/// saved and default, from `GET /api/v1/settings`.
pub(crate) async fn show_remote(remote: &Remote, json: bool) -> Result<(), Failure> {
    let request = remote.request(reqwest::Method::GET, "/api/v1/settings")?;
    let body = remote.send(request).await?;
    if json {
        println!("{body}");
        return Ok(());
    }
    let view: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    print!("{}", remote_text(&view, remote.server()));
    Ok(())
}

fn remote_text(view: &Value, server: &reqwest::Url) -> String {
    let locked: Vec<&str> = view["locked"]
        .as_array()
        .map(|l| l.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let cell = |v: &Value| match v {
        Value::Null => "-".to_owned(),
        other => other.to_string(),
    };
    let mut out = format!("engine settings of {server}\n");
    let _ = writeln!(
        out,
        "  {:<18}  {:>8}  {:>8}  {:>8}",
        "SETTING", "RUNNING", "SAVED", "DEFAULT"
    );
    for key in [
        "cache_mib",
        "cache_burst_mib",
        "peers",
        "bt_port",
        "dht",
        "public_trackers",
        "upnp",
        "natpmp",
        "stall_timeout_secs",
        "download_limit_kib",
        "upload_limit_kib",
        "update_check",
    ] {
        let lock = if locked.contains(&key) {
            "  (fixed by a launch option)"
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "  {key:<18}  {:>8}  {:>8}  {:>8}{lock}",
            cell(&view["running"][key]),
            cell(&view["saved"][key]),
            cell(&view["defaults"][key]),
        );
    }
    let persisted = match (
        view["persisted"].as_bool(),
        view["persistence_error"].as_str(),
    ) {
        (Some(true), _) => "on".to_owned(),
        (_, Some(error)) => format!("off ({error})"),
        _ => "off".to_owned(),
    };
    let _ = writeln!(out, "  persistence: {persisted}");
    if let Some(error) = view["bt_port_error"].as_str() {
        let _ = writeln!(out, "  BitTorrent port: {error}");
    }
    if view["restart_required"].as_bool() == Some(true) {
        let _ = writeln!(out, "  saved settings apply at the next restart");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| OsString::from(v))
        }
    }

    #[test]
    fn found_by_flag_then_environment_then_default_location() {
        let env = vars(&[
            ("HOME", "/home/me"),
            ("XDG_CONFIG_HOME", "/xdg"),
            ("APPDATA", r"C:\Users\me\AppData\Roaming"),
        ]);
        let default = default_path_in(&env).unwrap_or_default();
        let want = if cfg!(target_os = "macos") {
            PathBuf::from("/home/me/Library/Application Support/seedpipe/config.json")
        } else if cfg!(windows) {
            PathBuf::from(r"C:\Users\me\AppData\Roaming")
                .join("seedpipe")
                .join("config.json")
        } else {
            PathBuf::from("/xdg/seedpipe/config.json")
        };
        assert_eq!(default, want);
        let yes = |_: &Path| true;
        let no = |_: &Path| false;
        let flag = Path::new("/etc/sp.json");
        assert_eq!(
            locate_in(Some(flag), &env, &yes),
            Some((flag.to_owned(), Found::Flag))
        );
        assert_eq!(locate_in(None, &env, &yes), Some((want, Found::Default)));
        assert_eq!(
            locate_in(None, &env, &no),
            None,
            "a missing default file is fine"
        );
        let with_env = vars(&[("HOME", "/home/me"), ("SEEDPIPE_CONFIG", "/srv/sp.json")]);
        assert_eq!(
            locate_in(None, &with_env, &no),
            Some((PathBuf::from("/srv/sp.json"), Found::Env))
        );
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn xdg_config_home_must_be_absolute() {
        let env = vars(&[("HOME", "/home/me"), ("XDG_CONFIG_HOME", "rel")]);
        assert_eq!(
            default_path_in(&env),
            Some(PathBuf::from("/home/me/.config/seedpipe/config.json"))
        );
    }

    fn view(json: &str) -> ClientView {
        serde_json::from_str(json).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn client_settings_layer_options_file_and_defaults() {
        let s = client_settings(None, None, false, None, None).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            (s.server.0.as_str(), s.server.1),
            ("http://127.0.0.1:7373/", Source::Default)
        );
        assert_eq!(s.token, (None, Source::Default));
        let file = view(
            r#"{"client":{"server":"https://nas.lan:8443","token":"abc","allow_http":true,"player":"mpv"},"cache":"64MiB"}"#,
        );
        let s =
            client_settings(None, None, false, None, Some(&file)).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            (s.server.0.as_str(), s.server.1),
            ("https://nas.lan:8443/", Source::Client)
        );
        assert_eq!(s.token, (Some("abc".to_owned()), Source::Client));
        assert_eq!(s.allow_http, (true, Source::Client));
        assert_eq!(s.player, (Some("mpv".to_owned()), Source::Client));
        let given: reqwest::Url = "http://10.0.0.2:9000"
            .parse()
            .unwrap_or_else(|e| panic!("{e}"));
        let s = client_settings(Some(given), Some("t".into()), true, None, Some(&file))
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            (s.server.1, s.token.1, s.allow_http.1),
            (Source::Given, Source::Given, Source::Given)
        );
        assert!(
            client_settings(
                None,
                None,
                false,
                None,
                Some(&view(r#"{"client":{"server":"::"}}"#))
            )
            .is_err()
        );
    }

    #[test]
    fn the_client_sections_token_stays_with_its_server() {
        let file =
            view(r#"{"client":{"server":"https://nas.lan:8443","token":"T","allow_http":true}}"#);
        let url = |u: &str| u.parse::<reqwest::Url>().unwrap_or_else(|e| panic!("{e}"));
        let s = client_settings(
            Some(url("https://friend.example")),
            None,
            false,
            None,
            Some(&file),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            s.token,
            (None, Source::Default),
            "no token for another host"
        );
        assert_eq!(s.allow_http, (false, Source::Default));
        let s = client_settings(
            Some(url("https://NAS.lan:8443/")),
            None,
            false,
            None,
            Some(&file),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            s.token,
            (Some("T".to_owned()), Source::Client),
            "the same server"
        );
        let s = client_settings(
            Some(url("http://nas.lan:8443")),
            None,
            false,
            None,
            Some(&file),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(s.token.0, None, "another scheme is another origin");
        let both =
            view(r#"{"client":{"server":"https://nas.lan:8443","token":"T"},"token":"local"}"#);
        let s = client_settings(
            Some(url("http://127.0.0.1:7373")),
            None,
            false,
            None,
            Some(&both),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            s.token,
            (Some("local".to_owned()), Source::Daemon),
            "this machine's daemon takes its own token"
        );
        let loose = view(r#"{"client":{"token":"T"}}"#);
        let s = client_settings(
            Some(url("https://nas.lan")),
            None,
            false,
            None,
            Some(&loose),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            s.token,
            (Some("T".to_owned()), Source::Client),
            "a token without client.server is for whichever server is named"
        );
    }

    #[test]
    fn the_player_comes_from_the_environment_then_the_file() {
        let file = view(r#"{"client":{"player":"mpv"}}"#);
        let s = client_settings(None, None, false, Some("vlc".into()), Some(&file))
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(s.player, (Some("vlc".to_owned()), Source::Given));
        let s =
            client_settings(None, None, false, None, Some(&file)).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(s.player, (Some("mpv".to_owned()), Source::Client));
    }

    #[test]
    fn the_daemons_own_listen_and_token_serve_a_local_client() {
        let file = view(r#"{"listen":"0.0.0.0:8099","token":"secret"}"#);
        let s =
            client_settings(None, None, false, None, Some(&file)).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            (s.server.0.as_str(), s.server.1),
            ("http://127.0.0.1:8099/", Source::Daemon)
        );
        assert_eq!(s.token, (Some("secret".to_owned()), Source::Daemon));
        let remote: reqwest::Url = "http://192.0.2.7:7373"
            .parse()
            .unwrap_or_else(|e| panic!("{e}"));
        let s = client_settings(Some(remote), None, false, None, Some(&file))
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            s.token,
            (None, Source::Default),
            "the daemon's token never goes to another host"
        );
    }

    #[test]
    fn unknown_client_keys_are_refused() {
        assert!(serde_json::from_str::<ClientView>(r#"{"client":{"sever":"x"}}"#).is_err());
    }

    #[test]
    fn show_reports_each_value_with_its_source() {
        let file: serde_json::Map<String, Value> =
            serde_json::from_str(r#"{"cache":"128MiB","token":"hunter2","allow_hosts":["a.example","b.example"],"profile":"tv","no_natpmp":true,"download_limit":512,"proxy":"socks5://me:pw@10.0.0.1:1080"}"#)
                .unwrap_or_else(|e| panic!("{e}"));
        let settings =
            client_settings(None, None, false, None, None).unwrap_or_else(|e| panic!("{e}"));
        let located = (PathBuf::from("/etc/sp.json"), Found::Flag);
        let env = vars(&[
            ("SEEDPIPE_LISTEN", "0.0.0.0:9000"),
            ("SEEDPIPE_UPLOAD_LIMIT", "64"),
            ("HOME", "/home/me"),
        ]);
        let report = report(&settings, Some(&located), &file, &env);
        let serve = &report["serve"];
        assert_eq!(
            serve["listen"],
            json!({"value": "0.0.0.0:9000", "source": "SEEDPIPE_LISTEN"})
        );
        assert_eq!(
            serve["cache"],
            json!({"value": "128MiB", "source": "config file"})
        );
        assert_eq!(serve["token"]["value"], "(set)");
        assert_eq!(serve["allow_hosts"]["value"], "a.example, b.example");
        assert_eq!(
            serve["no_natpmp"],
            json!({"value": "true", "source": "config file"})
        );
        assert_eq!(
            serve["download_limit"],
            json!({"value": "512", "source": "config file"})
        );
        assert_eq!(
            serve["upload_limit"],
            json!({"value": "64", "source": "SEEDPIPE_UPLOAD_LIMIT"})
        );
        assert_eq!(
            serve["proxy"]["value"], "socks5://(credentials)@10.0.0.1:1080",
            "the proxy's credentials are never shown"
        );
        assert_eq!(
            serve["idle_unload"],
            json!({"value": "30", "source": "default"})
        );
        for key in [
            "no_lsd",
            "bind_interface",
            "bind_address",
            "cors_origins",
            "public_origin",
            "trust_proxy",
            "tls_self_signed",
        ] {
            assert_eq!(serve[key]["source"], "default", "{key}");
        }
        assert_eq!(
            serve["peers"],
            json!({"value": "40", "source": "default"}),
            "the tv profile's default"
        );
        assert_eq!(report["config_file"]["found_by"], "--config");
        let text = text(&report);
        assert!(!text.contains("hunter2"), "{text}");
        assert!(!text.contains("me:pw"), "{text}");
        assert!(
            text.lines()
                .any(|l| l.trim_start().starts_with("download_limit") && l.contains("512")),
            "{text}"
        );
        assert!(
            text.contains("config file: /etc/sp.json (--config)"),
            "{text}"
        );
        assert!(
            text.lines().any(|l| l.trim_start().starts_with("server")
                && l.contains("http://127.0.0.1:7373/")
                && l.ends_with("  default")),
            "{text}"
        );
    }

    #[test]
    fn remote_settings_table() {
        let view: Value = serde_json::from_str(
            r#"{"saved":{"cache_mib":128,"peers":null,"bt_port":null,"dht":null,"upnp":null,"natpmp":false,"stall_timeout_secs":null,"download_limit_kib":512,"upload_limit_kib":null,"update_check":false},
                "defaults":{"cache_mib":64,"peers":80,"bt_port":0,"dht":true,"upnp":true,"natpmp":true,"stall_timeout_secs":30,"download_limit_kib":0,"upload_limit_kib":0,"update_check":true},
                "running":{"cache_mib":64,"peers":80,"bt_port":51413,"dht":true,"upnp":true,"natpmp":true,"stall_timeout_secs":30,"download_limit_kib":512,"upload_limit_kib":0,"update_check":false},
                "locked":["peers"],"persisted":true,"persistence_error":null,"restart_supported":false,
                "restart_required":true,"bt_port_error":null}"#,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let server: reqwest::Url = "http://127.0.0.1:7373"
            .parse()
            .unwrap_or_else(|e| panic!("{e}"));
        let text = remote_text(&view, &server);
        assert!(text.contains("cache_mib") && text.contains("128"), "{text}");
        assert!(
            text.lines()
                .any(|l| l.trim_start().starts_with("natpmp") && l.contains("false")),
            "{text}"
        );
        assert!(
            text.lines()
                .any(|l| l.trim_start().starts_with("download_limit_kib") && l.contains("512")),
            "{text}"
        );
        assert!(text.contains("upload_limit_kib"), "{text}");
        assert!(
            text.lines()
                .any(|l| l.trim_start().starts_with("update_check") && l.contains("false")),
            "{text}"
        );
        assert!(
            text.lines()
                .any(|l| l.contains("peers") && l.contains("fixed by a launch option")),
            "{text}"
        );
        assert!(
            text.contains("persistence: on") && text.contains("next restart"),
            "{text}"
        );
    }
}
