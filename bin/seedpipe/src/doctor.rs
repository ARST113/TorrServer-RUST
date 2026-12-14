//! `seedpipe doctor`: checks of this machine (the ports, state directory and
//! limits `serve` would use) and of the daemon the client commands reach.

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use serde_json::{Map, Value, json};

use seedpipe_engine::EngineSettings;

use crate::{
    daemon::{Failure, Profile, Remote, RemoteArgs},
    units,
};

/// Free space below this in the state directory is worth a warning.
const LOW_DISK: u64 = 100 << 20;

/// How long each daemon request may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Level {
    Ok,
    Info,
    Warn,
    Fail,
}

impl Level {
    fn label(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Fail => "FAIL",
        }
    }
}

struct Check {
    area: &'static str,
    name: &'static str,
    level: Level,
    detail: String,
}

#[derive(Default)]
struct Report(Vec<Check>);

impl Report {
    fn add(
        &mut self,
        area: &'static str,
        name: &'static str,
        level: Level,
        detail: impl Into<String>,
    ) {
        self.0.push(Check {
            area,
            name,
            level,
            detail: detail.into(),
        });
    }

    fn failed(&self) -> bool {
        self.0.iter().any(|c| c.level == Level::Fail)
    }

    fn json(&self) -> Value {
        let checks: Vec<Value> = self
            .0
            .iter()
            .map(|c| json!({"area": c.area, "check": c.name, "status": c.level.label().to_ascii_lowercase(), "detail": c.detail}))
            .collect();
        json!({ "ok": !self.failed(), "checks": checks })
    }

    fn text(&self) -> String {
        let width = self.0.iter().map(|c| c.name.len()).max().unwrap_or(0);
        let mut out = String::new();
        let mut area = "";
        for c in &self.0 {
            if c.area != area {
                area = c.area;
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(area);
                out.push('\n');
            }
            out.push_str(&format!(
                "  {:<4}  {:<width$}  {}\n",
                c.level.label(),
                c.name,
                c.detail
            ));
        }
        out
    }
}

/// The settings serve would start with, short of its own options.
struct Local {
    profile: Profile,
    listen: SocketAddr,
    bt_port: u16,
    state_dir: Option<PathBuf>,
    no_state: bool,
    cache: u64,
    peers: usize,
    dht: bool,
    public_trackers: bool,
    upnp: bool,
    natpmp: bool,
    lsd: bool,
    /// Whether the daemon asks GitHub once a day for a newer release.
    update_check: bool,
    /// `proxy`, `bind_interface` or `bind_address` and its value, when set.
    egress: Option<(&'static str, String)>,
}

/// A serve setting from [`crate::config::effective_serve`]: `None` for a default.
fn given<'a>(serve: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    let entry = serve.get(key)?;
    (entry["source"] != "default")
        .then(|| entry["value"].as_str())
        .flatten()
}

fn local_settings(
    serve: &Map<String, Value>,
    profile: Option<Profile>,
    report: &mut Report,
) -> Local {
    use clap::ValueEnum;
    let profile = profile
        .or_else(|| given(serve, "profile").and_then(|p| Profile::from_str(p, true).ok()))
        .unwrap_or(Profile::Desktop);
    let cfg = profile.config();
    let mut parsed = |key: &'static str, parse: &dyn Fn(&str) -> Option<()>| {
        if let Some(value) = given(serve, key)
            && parse(value).is_none()
        {
            report.add(
                "this machine",
                "config",
                Level::Fail,
                format!("{key} = {value:?} is not valid"),
            );
        }
    };
    parsed("listen", &|v| v.parse::<SocketAddr>().ok().map(drop));
    parsed("bt_port", &|v| v.parse::<u16>().ok().map(drop));
    parsed("cache", &|v| crate::parse_size(v).ok().map(drop));
    parsed("cache_burst", &|v| crate::parse_burst(v).ok().map(drop));
    parsed("peers", &|v| v.parse::<usize>().ok().map(drop));
    Local {
        profile,
        listen: given(serve, "listen")
            .and_then(|v| v.parse().ok())
            .unwrap_or(SocketAddr::from(([127, 0, 0, 1], 7373))),
        bt_port: given(serve, "bt_port")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0),
        state_dir: given(serve, "state_dir")
            .map(PathBuf::from)
            .or_else(crate::daemon::default_state_dir),
        // As serve: a state directory given by its environment variable (or
        // option) wins over the file's no_state.
        no_state: given(serve, "no_state") == Some("true")
            && serve.get("state_dir").map(|e| &e["source"]) != Some(&json!("SEEDPIPE_STATE_DIR")),
        cache: given(serve, "cache")
            .and_then(|v| crate::parse_size(v).ok())
            .unwrap_or(cfg.cache_bytes),
        peers: given(serve, "peers")
            .and_then(|v| v.parse().ok())
            .unwrap_or(cfg.peer_target),
        // As serve: the file's no_* keys turn these off; otherwise the
        // profile decides.
        dht: !turned_off(serve, "no_dht"),
        public_trackers: cfg.public_trackers && !turned_off(serve, "no_public_trackers"),
        upnp: cfg.upnp && !turned_off(serve, "no_upnp"),
        natpmp: cfg.natpmp && !turned_off(serve, "no_natpmp"),
        lsd: cfg.lsd && !turned_off(serve, "no_lsd"),
        update_check: cfg.update_check && !turned_off(serve, "no_update_check"),
        egress: ["proxy", "bind_interface", "bind_address"]
            .into_iter()
            .find_map(|key| given(serve, key).map(|v| (key, v.to_owned()))),
    }
}

/// Whether the config file (or environment) sets `no_x` to true, which also
/// fixes the setting against saved ones.
fn turned_off(serve: &Map<String, Value>, key: &str) -> bool {
    given(serve, key) == Some("true")
}

/// The settings saved from the web console: read from the store, or while
/// the daemon on this machine (`here`) holds it, from that daemon.
async fn saved(local: &Local, here: Option<&Remote>) -> Result<Option<EngineSettings>, String> {
    let Some(dir) = local.state_dir.as_deref().filter(|_| !local.no_state) else {
        return Ok(None);
    };
    let error = match crate::daemon::saved_settings(dir) {
        Ok(saved) => return Ok(saved),
        Err(e) => e,
    };
    let Some(remote) = here else {
        return Err(error);
    };
    let request = remote
        .request(reqwest::Method::GET, "/api/v1/settings")?
        .timeout(REQUEST_TIMEOUT);
    let body = remote.send(request).await.map_err(|e| e.message)?;
    let view: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    serde_json::from_value(view["saved"].clone())
        .map(Some)
        .map_err(|e| e.to_string())
}

/// Apply `saved` where neither the environment nor the config file sets the
/// value, as serve does, and say which it took.
fn apply_saved(
    local: &mut Local,
    serve: &Map<String, Value>,
    saved: Result<Option<EngineSettings>, String>,
    report: &mut Report,
) {
    const AREA: &str = "this machine";
    let saved = match saved {
        Ok(Some(saved)) => saved,
        Ok(None) => return,
        Err(e) => {
            report.add(
                AREA,
                "saved settings",
                Level::Info,
                format!("not read ({e}); the checks below leave them out"),
            );
            return;
        }
    };
    let mut taken = Vec::new();
    if let (Some(port), None) = (saved.bt_port, given(serve, "bt_port")) {
        local.bt_port = port;
        taken.push(format!("bt_port {port}"));
    }
    if let (Some(peers), None) = (saved.peers, given(serve, "peers")) {
        local.peers = usize::from(peers);
        taken.push(format!("peers {peers}"));
    }
    if let (Some(mib), None) = (saved.cache_mib, given(serve, "cache")) {
        local.cache = u64::from(mib) << 20;
        taken.push(format!("cache {}", units::size(local.cache)));
    }
    for (value, key, on) in [
        (saved.dht, "no_dht", &mut local.dht),
        (
            saved.public_trackers,
            "no_public_trackers",
            &mut local.public_trackers,
        ),
        (saved.upnp, "no_upnp", &mut local.upnp),
        (saved.natpmp, "no_natpmp", &mut local.natpmp),
        (
            saved.update_check,
            "no_update_check",
            &mut local.update_check,
        ),
    ] {
        if let (Some(value), false) = (value, turned_off(serve, key)) {
            *on = value;
            taken.push(format!(
                "{} {}",
                &key[3..],
                if value { "on" } else { "off" }
            ));
        }
    }
    if !taken.is_empty() {
        report.add(
            AREA,
            "saved settings",
            Level::Info,
            format!("{} (saved from the web console)", taken.join(", ")),
        );
    }
}

/// Whether a TCP listener could bind `addr` (bind only, never listen, so no
/// firewall prompt; with `SO_REUSEADDR` on Unix, as serve's bind has).
fn can_bind(addr: SocketAddr) -> std::io::Result<()> {
    let socket = if addr.is_ipv4() {
        tokio::net::TcpSocket::new_v4()?
    } else {
        tokio::net::TcpSocket::new_v6()?
    };
    #[cfg(unix)]
    socket.set_reuseaddr(true)?;
    socket.bind(addr)
}

/// Whether files can be created in `dir` (tried with a file removed at once).
fn writable(dir: &Path) -> std::io::Result<()> {
    let probe = dir.join(format!(".seedpipe-doctor-{}", std::process::id()));
    std::fs::File::create(&probe)?;
    std::fs::remove_file(&probe)
}

fn check_state_dir(local: &Local, report: &mut Report) {
    const AREA: &str = "this machine";
    if local.no_state {
        report.add(
            AREA,
            "state",
            Level::Info,
            "off (no_state): torrents do not survive a restart",
        );
        return;
    }
    if !cfg!(feature = "persist") {
        report.add(
            AREA,
            "state",
            Level::Info,
            "not built in (the persist feature is off)",
        );
        return;
    }
    let Some(dir) = &local.state_dir else {
        report.add(
            AREA,
            "state",
            Level::Warn,
            "no state directory (set --state-dir): torrents will not survive a restart",
        );
        return;
    };
    // The directory, or the nearest existing parent serve would create it in.
    let existing = dir.ancestors().find(|p| p.is_dir());
    let Some(existing) = existing else {
        report.add(
            AREA,
            "state",
            Level::Fail,
            format!("{} has no existing parent directory", dir.display()),
        );
        return;
    };
    if dir.exists() && !dir.is_dir() {
        report.add(
            AREA,
            "state",
            Level::Fail,
            format!("{} is not a directory", dir.display()),
        );
        return;
    }
    if let Err(e) = writable(existing) {
        report.add(
            AREA,
            "state",
            Level::Fail,
            format!("{} is not writable: {e}", existing.display()),
        );
        return;
    }
    let store = dir.join("seedpipe.redb");
    let size = std::fs::metadata(&store).map(|m| m.len()).ok();
    let what = match size {
        Some(len) => format!("{} (store {})", dir.display(), units::size(len)),
        None if existing == dir.as_path() => format!("{} (no store yet)", dir.display()),
        None => format!("{} (created at the first start)", dir.display()),
    };
    report.add(AREA, "state", Level::Ok, format!("{what}, writable"));
    match seedpipe::host::free_space(existing) {
        Some(free) if free < LOW_DISK => {
            report.add(
                AREA,
                "disk",
                Level::Warn,
                format!("{} free: saving torrents may fail", units::size(free)),
            );
        }
        Some(free) => report.add(
            AREA,
            "disk",
            Level::Ok,
            format!("{} free", units::size(free)),
        ),
        None => report.add(
            AREA,
            "disk",
            Level::Info,
            "free space not checked on this platform",
        ),
    }
}

fn check_ports(local: &Local, report: &mut Report, daemon_here: bool) {
    const AREA: &str = "this machine";
    match can_bind(local.listen) {
        Ok(()) => report.add(
            AREA,
            "HTTP port",
            Level::Ok,
            format!("{} is free", local.listen),
        ),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && daemon_here => report.add(
            AREA,
            "HTTP port",
            Level::Ok,
            format!("{} is in use by the running daemon", local.listen),
        ),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => report.add(
            AREA,
            "HTTP port",
            Level::Warn,
            format!(
                "{} is taken by another program; serve would fail there (use --listen)",
                local.listen
            ),
        ),
        Err(e) => report.add(
            AREA,
            "HTTP port",
            Level::Fail,
            format!("cannot bind {}: {e}", local.listen),
        ),
    }
    if local.bt_port == 0 {
        report.add(
            AREA,
            "BitTorrent port",
            Level::Ok,
            "chosen at each start (bt_port 0)",
        );
        return;
    }
    let addr = SocketAddr::from(([0, 0, 0, 0], local.bt_port));
    match can_bind(addr) {
        Ok(()) => report.add(
            AREA,
            "BitTorrent port",
            Level::Ok,
            format!("{} is free", local.bt_port),
        ),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => report.add(
            AREA,
            "BitTorrent port",
            Level::Warn,
            format!(
                "{} is taken{}; serve would run outbound-only",
                local.bt_port,
                if daemon_here {
                    " (perhaps by the running daemon)"
                } else {
                    ""
                }
            ),
        ),
        Err(e) => report.add(
            AREA,
            "BitTorrent port",
            Level::Warn,
            format!("cannot bind {}: {e}", local.bt_port),
        ),
    }
}

fn check_limits(local: &Local, report: &mut Report) {
    const AREA: &str = "this machine";
    let capped = seedpipe::host::peer_limit(local.peers);
    match seedpipe::host::fd_limit() {
        Some(limit) if capped < local.peers => report.add(
            AREA,
            "open files",
            Level::Warn,
            format!(
                "limit {limit} caps the peer target at {capped} of {} (raise ulimit -n)",
                local.peers
            ),
        ),
        Some(limit) => report.add(
            AREA,
            "open files",
            Level::Ok,
            format!("limit {limit} allows the peer target of {}", local.peers),
        ),
        None => report.add(
            AREA,
            "open files",
            Level::Info,
            "no limit to check on this platform",
        ),
    }
    let memory = seedpipe::host::sample().memory_available_bytes;
    let cache = format!(
        "{} payload cache ({} profile; raised to four pieces of a torrent with larger ones)",
        units::size(local.cache),
        match local.profile {
            Profile::Desktop => "desktop",
            Profile::Tv => "tv",
        }
    );
    match memory {
        Some(free) if local.cache > free / 2 => report.add(
            AREA,
            "memory",
            Level::Warn,
            format!("{cache} is over half the {} available", units::size(free)),
        ),
        Some(free) => report.add(
            AREA,
            "memory",
            Level::Ok,
            format!("{cache}; {} available", units::size(free)),
        ),
        None => report.add(AREA, "memory", Level::Info, cache),
    }
    report.add(
        AREA,
        "HTTP limits",
        Level::Info,
        format!(
            "{} connections per listener, {} per non-loopback client",
            seedpipe_httpd::MAX_CONNECTIONS,
            seedpipe_httpd::MAX_CONNECTIONS_PER_CLIENT
        ),
    );
}

/// What serve would start with for DHT, port mapping and local service
/// discovery: the profile's defaults, then the config file, then saved
/// settings.
fn check_discovery(local: &Local, report: &mut Report) {
    let on = |b: bool| if b { "on" } else { "off" };
    // An egress option turns LSD and port mapping off; a proxy the DHT too.
    let egress = local.egress.as_ref();
    let mapped = egress.is_none();
    let proxy = egress.is_some_and(|(key, _)| *key == "proxy");
    let mut detail = format!(
        "DHT {}, public trackers {}, UPnP {}, NAT-PMP/PCP {}, LSD {} ({} profile defaults, then the config and saved settings)",
        on(local.dht && !proxy),
        on(local.dht && local.public_trackers),
        on(local.upnp && mapped),
        on(local.natpmp && mapped),
        on(local.lsd && mapped),
        match local.profile {
            Profile::Desktop => "desktop",
            Profile::Tv => "tv",
        }
    );
    if let Some((key, value)) = egress {
        let value = if proxy {
            "a SOCKS5 proxy"
        } else {
            value.as_str()
        };
        detail.push_str(&format!(
            "; peer traffic only through {value} ({key}), which keeps LSD and port mapping{} off",
            if proxy { " and the DHT" } else { "" }
        ));
    }
    report.add("this machine", "discovery", Level::Info, detail);
}

/// Whether serve would ask GitHub once a day for a newer release: on unless
/// the config or saved settings turn it off.
fn check_update(local: &Local, report: &mut Report) {
    let detail = if local.update_check {
        "on: the daemon asks GitHub once a day for the latest release (no_update_check turns it off)"
    } else {
        "off"
    };
    report.add("this machine", "update check", Level::Info, detail);
}

/// The version and commit a `/metrics` page names in `seedpipe_build_info`.
/// The commit is None when the daemon does not know it (an empty label) or
/// predates the label.
fn metrics_build(metrics: &str) -> Option<(&str, Option<&str>)> {
    let line = metrics
        .lines()
        .find(|l| l.starts_with("seedpipe_build_info{"))?;
    let labels = &line["seedpipe_build_info{".len()..line.find('}')?];
    let label = |key: &str| {
        labels.split(',').find_map(|pair| {
            let value = pair.strip_prefix(key)?.strip_prefix("=\"")?;
            value.strip_suffix('"')
        })
    };
    Some((label("version")?, label("commit").filter(|c| !c.is_empty())))
}

/// The doctor's verdict on the daemon's build against this client's: the
/// versions must match, and so must the commits when both builds know theirs.
fn version_check(theirs: (&str, Option<&str>), ours: (&str, Option<&str>)) -> (Level, String) {
    let show = |(version, commit): (&str, Option<&str>)| match commit {
        Some(commit) => format!("{version} ({commit})"),
        None => version.to_owned(),
    };
    let same_commit = match (theirs.1, ours.1) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    };
    if theirs.0 == ours.0 && same_commit {
        (Level::Ok, show(theirs))
    } else {
        (
            Level::Warn,
            format!("{}, this client is {}", show(theirs), show(ours)),
        )
    }
}

/// The value of the unlabelled sample `name` on a `/metrics` page.
fn metric_value(metrics: &str, name: &str) -> Option<u64> {
    metrics.lines().find_map(|line| {
        let value = line.strip_prefix(name)?.strip_prefix(' ')?;
        let value: f64 = value.trim().parse().ok()?;
        (value.is_finite() && value >= 0.0).then_some(value as u64)
    })
}

/// Check the daemon `remote` reaches; whether it answered at all.
async fn check_daemon(remote: &Remote, explicit: bool, report: &mut Report) -> bool {
    const AREA: &str = "daemon";
    let started = Instant::now();
    let request = match remote.request(reqwest::Method::GET, "/api/v1/status") {
        Ok(request) => request.timeout(REQUEST_TIMEOUT),
        Err(e) => {
            report.add(AREA, "reachable", Level::Fail, e);
            return false;
        }
    };
    let response = match request.send().await {
        Ok(response) => response,
        Err(e) => {
            // Nothing running where nobody said one would be is no fault.
            let level = if explicit { Level::Fail } else { Level::Info };
            let message = remote.transport_failure(&e).message.replace('\n', " ");
            report.add(AREA, "reachable", level, message);
            return false;
        }
    };
    report.add(
        AREA,
        "reachable",
        Level::Ok,
        format!(
            "{} answered in {} ms",
            remote.server(),
            started.elapsed().as_millis()
        ),
    );
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    match status.as_u16() {
        200 => report.add(
            AREA,
            "auth",
            Level::Ok,
            if remote.has_token() {
                "the token is accepted"
            } else {
                "no token needed"
            },
        ),
        401 => {
            report.add(
                AREA,
                "auth",
                Level::Fail,
                if remote.has_token() {
                    "the daemon rejects the token (check --token, SEEDPIPE_TOKEN or client.token)"
                } else {
                    "the daemon needs a token (--token, SEEDPIPE_TOKEN or client.token)"
                },
            );
            return true;
        }
        403 => {
            report.add(
                AREA,
                "auth",
                Level::Fail,
                "management is refused from this address: the daemon accepts it over plain HTTP from loopback only, unless it runs with --lan-control (or use its HTTPS listener)",
            );
            return true;
        }
        _ => {
            report.add(
                AREA,
                "auth",
                Level::Fail,
                crate::daemon::response_error(status, &body),
            );
            return true;
        }
    }
    let ours = (
        seedpipe_types::build::VERSION,
        seedpipe_types::build::COMMIT,
    );
    let metrics = match remote.request(reqwest::Method::GET, "/metrics") {
        Ok(request) => match request.timeout(REQUEST_TIMEOUT).send().await {
            Ok(r) if r.status().is_success() => r.text().await.ok(),
            _ => None,
        },
        Err(_) => None,
    };
    match metrics.as_deref().and_then(metrics_build) {
        Some(theirs) => {
            let (level, detail) = version_check(theirs, ours);
            report.add(AREA, "version", level, detail)
        }
        None => report.add(AREA, "version", Level::Info, "not reported"),
    }
    let snapshot: Value = serde_json::from_str(&body).unwrap_or_default();
    let persistence = &snapshot["persistence"];
    match (
        persistence["status"].as_str(),
        persistence["error"].as_str(),
    ) {
        (Some("ok"), _) => report.add(AREA, "persistence", Level::Ok, "torrents survive a restart"),
        (Some("error"), error) => report.add(
            AREA,
            "persistence",
            Level::Fail,
            format!("the store failed: {}", error.unwrap_or("unknown error")),
        ),
        (Some("off"), _) => report.add(
            AREA,
            "persistence",
            Level::Info,
            "off: torrents do not survive a restart",
        ),
        _ => report.add(AREA, "persistence", Level::Info, "not reported"),
    }
    let network = &snapshot["network"];
    match (
        network["bt_port_error"].as_str(),
        network["bt_port"].as_u64(),
    ) {
        (Some(error), _) => report.add(
            AREA,
            "BitTorrent port",
            Level::Warn,
            format!("not listening ({error}): outbound connections only, fewer peers"),
        ),
        (None, Some(port)) => report.add(
            AREA,
            "BitTorrent port",
            Level::Ok,
            format!("listening on {port}"),
        ),
        _ => report.add(AREA, "BitTorrent port", Level::Info, "not reported"),
    }
    let free = metrics
        .as_deref()
        .and_then(|m| metric_value(m, "seedpipe_host_state_free_bytes"));
    match free {
        Some(free) if free < LOW_DISK => report.add(
            AREA,
            "disk",
            Level::Warn,
            format!(
                "{} free for its state: saving torrents may fail",
                units::size(free)
            ),
        ),
        Some(free) => report.add(
            AREA,
            "disk",
            Level::Ok,
            format!("{} free for its state", units::size(free)),
        ),
        None if persistence["status"].as_str() == Some("off") => {}
        None => report.add(AREA, "disk", Level::Info, "free space not reported"),
    }
    true
}

/// `seedpipe doctor`.
pub(crate) async fn run(
    profile: Option<Profile>,
    json: bool,
    connection: RemoteArgs,
) -> Result<(), Failure> {
    let mut report = Report::default();
    let serve = match crate::config::effective_serve(connection.config.as_deref()) {
        Ok(serve) => serve,
        Err(e) => {
            report.add("this machine", "config", Level::Fail, e);
            Map::new()
        }
    };
    let mut local = local_settings(&serve, profile, &mut report);
    let mut daemon = Report::default();
    let here = match connection.connect_named() {
        Ok((remote, named)) => {
            let reached = check_daemon(&remote, named, &mut daemon).await;
            // The daemon on this machine holds its own port and store.
            (reached && crate::daemon::loopback_host(remote.server())).then_some(remote)
        }
        Err(e) => {
            daemon.add("daemon", "config", Level::Fail, e.message);
            None
        }
    };
    let reached = here.is_some();
    let saved = saved(&local, here.as_ref()).await;
    apply_saved(&mut local, &serve, saved, &mut report);
    check_ports(&local, &mut report, reached);
    check_state_dir(&local, &mut report);
    check_limits(&local, &mut report);
    check_discovery(&local, &mut report);
    check_update(&local, &mut report);
    report.0.extend(daemon.0);
    if json {
        println!("{}", report.json());
    } else {
        print!("{}", report.text());
    }
    if report.failed() {
        Err(Failure {
            message: "some checks failed".to_owned(),
            code: 1,
        })
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_space_from_metrics() {
        let page = "# HELP seedpipe_host_state_free_bytes h\n# TYPE seedpipe_host_state_free_bytes gauge\nseedpipe_host_state_free_bytes 5368709120\nseedpipe_host_state_free_bytes_x 1\n";
        assert_eq!(
            metric_value(page, "seedpipe_host_state_free_bytes"),
            Some(5 << 30)
        );
        assert_eq!(metric_value(page, "seedpipe_host_state_free"), None);
        assert_eq!(metric_value("x 1e3\n", "x"), Some(1000));
        assert_eq!(metric_value("x NaN\n", "x"), None);
    }

    #[test]
    fn version_from_metrics() {
        let metrics = "# HELP x\nseedpipe_build_info{version=\"0.1.0\",profile=\"tv\"} 1\n";
        assert_eq!(metrics_build(metrics), Some(("0.1.0", None)));
        let metrics =
            "seedpipe_build_info{version=\"0.1.0\",commit=\"3f2a9c1d0b7e\",profile=\"tv\"} 1\n";
        assert_eq!(
            metrics_build(metrics),
            Some(("0.1.0", Some("3f2a9c1d0b7e")))
        );
        let metrics = "seedpipe_build_info{version=\"0.1.0\",commit=\"\",profile=\"tv\"} 1\n";
        assert_eq!(metrics_build(metrics), Some(("0.1.0", None)));
        assert_eq!(metrics_build("seedpipe_up 1\n"), None);
    }

    #[test]
    fn version_check_compares_commits_when_both_are_known() {
        let ok = |theirs, ours| version_check(theirs, ours).0 == Level::Ok;
        assert!(ok(("0.1.0", None), ("0.1.0", None)));
        assert!(ok(("0.1.0", Some("abc")), ("0.1.0", None)));
        assert!(ok(("0.1.0", None), ("0.1.0", Some("abc"))));
        assert!(ok(("0.1.0", Some("abc")), ("0.1.0", Some("abc"))));
        assert!(!ok(("0.1.0", Some("abc")), ("0.1.0", Some("def"))));
        assert!(!ok(("0.1.0", None), ("0.2.0", None)));
        assert_eq!(
            version_check(("0.1.0", Some("abc")), ("0.1.0", Some("def"))).1,
            "0.1.0 (abc), this client is 0.1.0 (def)"
        );
        assert_eq!(
            version_check(("0.1.0", Some("abc")), ("0.1.0", None)).1,
            "0.1.0 (abc)"
        );
    }

    #[test]
    fn a_taken_port_is_reported() {
        let held = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap_or_else(|e| panic!("{e}"));
        let addr = held.local_addr().unwrap_or_else(|e| panic!("{e}"));
        let local = Local {
            profile: Profile::Desktop,
            listen: addr,
            bt_port: 0,
            state_dir: None,
            no_state: true,
            cache: 1 << 20,
            peers: 10,
            dht: true,
            public_trackers: true,
            upnp: true,
            natpmp: true,
            lsd: true,
            update_check: true,
            egress: None,
        };
        let mut report = Report::default();
        check_ports(&local, &mut report, false);
        assert_eq!(report.0[0].level, Level::Warn, "{}", report.text());
        assert!(report.0[0].detail.contains("taken by another program"));
        let mut report = Report::default();
        check_ports(&local, &mut report, true);
        assert_eq!(report.0[0].level, Level::Ok, "the daemon's own port");
        drop(held);
    }

    #[test]
    fn state_directory_must_be_writable() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let mut local = Local {
            profile: Profile::Desktop,
            listen: SocketAddr::from(([127, 0, 0, 1], 0)),
            bt_port: 0,
            state_dir: Some(dir.path().join("new")),
            no_state: false,
            cache: 1 << 20,
            peers: 10,
            dht: true,
            public_trackers: true,
            upnp: true,
            natpmp: true,
            lsd: true,
            update_check: true,
            egress: None,
        };
        let mut report = Report::default();
        check_state_dir(&local, &mut report);
        if cfg!(feature = "persist") {
            assert_eq!(report.0[0].level, Level::Ok, "{}", report.text());
            assert!(report.0[0].detail.contains("created at the first start"));
        }
        let file = dir.path().join("plain");
        std::fs::write(&file, "x").unwrap_or_else(|e| panic!("{e}"));
        local.state_dir = Some(file);
        let mut report = Report::default();
        check_state_dir(&local, &mut report);
        if cfg!(feature = "persist") {
            assert_eq!(report.0[0].level, Level::Fail, "{}", report.text());
        }
    }

    #[test]
    fn settings_come_from_the_config_values() {
        let serve: Map<String, Value> = serde_json::from_str(
            r#"{"listen":{"value":"0.0.0.0:9000","source":"SEEDPIPE_LISTEN"},
                "cache":{"value":"128MiB","source":"config file"},
                "peers":{"value":"80","source":"default"},
                "bt_port":{"value":"x","source":"config file"}}"#,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let mut report = Report::default();
        let local = local_settings(&serve, Some(Profile::Tv), &mut report);
        assert_eq!(local.listen, SocketAddr::from(([0, 0, 0, 0], 9000)));
        assert_eq!(local.cache, 128 << 20);
        assert_eq!(
            local.peers,
            Profile::Tv.config().peer_target,
            "a default follows the profile"
        );
        assert!(
            report.failed() && report.text().contains("bt_port"),
            "{}",
            report.text()
        );
    }

    #[test]
    fn discovery_follows_the_profile_the_config_and_saved_settings() {
        let none = Map::new();
        let mut report = Report::default();
        let tv = local_settings(&none, Some(Profile::Tv), &mut report);
        assert_eq!(
            (tv.dht, tv.upnp, tv.natpmp, tv.lsd),
            (true, true, true, true),
            "tv maps its port and uses LSD as the desktop does"
        );
        check_discovery(&tv, &mut report);
        let text = report.text();
        assert!(
            text.contains(
                "DHT on, public trackers on, UPnP on, NAT-PMP/PCP on, LSD on (tv profile"
            ),
            "{text}"
        );
        let serve: Map<String, Value> = serde_json::from_str(
            r#"{"no_lsd":{"value":"true","source":"config file"},
                "no_natpmp":{"value":"true","source":"config file"},
                "no_update_check":{"value":"true","source":"config file"},
                "bind_interface":{"value":"tun0","source":"SEEDPIPE_BIND_INTERFACE"}}"#,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let mut report = Report::default();
        let mut local = local_settings(&serve, None, &mut report);
        let saved = EngineSettings {
            upnp: Some(false),
            natpmp: Some(true),
            dht: Some(false),
            update_check: Some(true),
            ..EngineSettings::default()
        };
        apply_saved(&mut local, &serve, Ok(Some(saved)), &mut report);
        assert_eq!(
            (
                local.dht,
                local.upnp,
                local.natpmp,
                local.lsd,
                local.update_check
            ),
            (false, false, false, false, false),
            "saved settings apply except where the config turned one off"
        );
        check_discovery(&local, &mut report);
        let text = report.text();
        assert!(
            text.contains("upnp off") && !text.contains("natpmp on"),
            "{text}"
        );
        assert!(text.contains("through tun0 (bind_interface)"), "{text}");
        let serve: Map<String, Value> = serde_json::from_str(
            r#"{"proxy":{"value":"socks5://(credentials)@10.0.0.1:1080","source":"config file"}}"#,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let mut report = Report::default();
        let local = local_settings(&serve, None, &mut report);
        check_discovery(&local, &mut report);
        let text = report.text();
        assert!(
            text.contains("DHT off, public trackers on, UPnP off, NAT-PMP/PCP off, LSD off"),
            "a proxy carries trackers only: {text}"
        );
        assert!(
            text.contains("a SOCKS5 proxy") && !text.contains("10.0.0.1"),
            "{text}"
        );
    }

    #[test]
    fn saved_settings_fill_in_what_nothing_else_sets() {
        let serve: Map<String, Value> = serde_json::from_str(
            r#"{"peers":{"value":"30","source":"SEEDPIPE_PEERS"},
                "bt_port":{"value":"0 (automatic)","source":"default"}}"#,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let mut report = Report::default();
        let mut local = local_settings(&serve, None, &mut report);
        let saved = EngineSettings {
            bt_port: Some(51413),
            peers: Some(80),
            cache_mib: Some(256),
            ..EngineSettings::default()
        };
        apply_saved(&mut local, &serve, Ok(Some(saved)), &mut report);
        assert_eq!(
            (local.bt_port, local.peers, local.cache),
            (51413, 30, 256 << 20),
            "the environment's peers win"
        );
        assert!(report.text().contains("bt_port 51413"), "{}", report.text());
        let mut report = Report::default();
        apply_saved(&mut local, &serve, Err("in use".into()), &mut report);
        assert!(
            report.text().contains("not read (in use)"),
            "{}",
            report.text()
        );
    }

    #[cfg(feature = "persist")]
    #[test]
    fn saved_settings_are_read_from_the_store() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(crate::daemon::saved_settings(dir.path()), Ok(None));
        assert!(
            !dir.path().join("seedpipe.redb").exists(),
            "doctor never creates a store"
        );
        let store =
            seedpipe_persist_redb::RedbStore::open(&dir.path().join("seedpipe.redb"), 1 << 20)
                .unwrap_or_else(|e| panic!("{e}"));
        let saved = EngineSettings {
            bt_port: Some(51413),
            ..EngineSettings::default()
        };
        saved.save(&store).unwrap_or_else(|e| panic!("{e}"));
        assert!(
            crate::daemon::saved_settings(dir.path()).is_err(),
            "held by a running daemon"
        );
        drop(store);
        assert_eq!(crate::daemon::saved_settings(dir.path()), Ok(Some(saved)));
    }

    #[test]
    fn a_state_dir_from_the_environment_overrides_no_state() {
        let serve = |state_dir: &str| -> Map<String, Value> {
            serde_json::from_str(&format!(
                r#"{{"no_state":{{"value":"true","source":"config file"}},
                    "state_dir":{{"value":"/mnt/full","source":"{state_dir}"}}}}"#
            ))
            .unwrap_or_else(|e| panic!("{e}"))
        };
        let mut report = Report::default();
        let local = local_settings(&serve("SEEDPIPE_STATE_DIR"), None, &mut report);
        assert!(!local.no_state);
        assert_eq!(local.state_dir, Some(PathBuf::from("/mnt/full")));
        let local = local_settings(&serve("config file"), None, &mut report);
        assert!(local.no_state, "the file's own state_dir does not");
    }
}
