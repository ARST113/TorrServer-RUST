//! `seedpipe`: stream media files inside torrents over HTTP (DESIGN §11).

use std::{io::IsTerminal, net::SocketAddr, process::ExitCode, time::Duration};

use clap::{Parser, Subcommand};
use seedpipe_engine::{
    AddOptions, BufferAsk, Engine, EngineConfig, Link, Meta, StreamHealth, TorrentHandle,
};
use seedpipe_types::FileIdx;
use select::Naming;

mod config;
mod daemon;
mod doctor;
#[cfg(all(unix, feature = "mdns"))]
mod mdns;
#[cfg(feature = "web-ui")]
mod pair;
mod play;
mod remote_status;
mod select;
mod service;
mod source;
mod status;
mod units;

#[derive(Parser)]
#[command(
    name = "seedpipe",
    version = version(),
    about = "Stream media from BitTorrent v1 torrents over HTTP",
    long_about = "Stream media from BitTorrent v1 torrents over HTTP with byte-range support for seeking. Use stream for a single torrent, or serve to manage a library through the CLI, HTTP API, and optional web console.",
    after_long_help = "One-shot playback
  seedpipe info movie.torrent
  seedpipe stream movie.torrent --exec 'mpv {url}'

Daemon workflow (run serve in a separate terminal)
  seedpipe serve
  seedpipe add movie.torrent --category movie
  seedpipe ls --human
  seedpipe play movie --exec mpv
  seedpipe files movie
  seedpipe playback movie --file 0

Run seedpipe <command> --help for command-specific options."
)]
struct Cli {
    /// Increase log verbosity. Repeat for more detail.
    ///
    /// Stderr starts at warnings. Use -v for info, -vv for debug, and -vvv
    /// for trace output including dependencies. Log files start one level higher.
    #[arg(short, long, action = clap::ArgAction::Count, global = true, help_heading = "Logging")]
    verbose: u8,
    /// Append logs to a file. Use "-" for stderr.
    ///
    /// Logs default to stderr. During the interactive stream status display,
    /// logs go to seedpipe.log in $XDG_STATE_HOME/seedpipe or ~/.local/state/seedpipe
    /// (Linux), ~/Library/Logs/seedpipe (macOS) or %LOCALAPPDATA%\seedpipe (Windows).
    #[arg(long, global = true, value_name = "PATH", help_heading = "Logging")]
    log_file: Option<std::path::PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

/// `--version`: the package version, the commit and date a release was built
/// from (see `seedpipe_types::build`) and the OS and architecture, so a report
/// names the build.
fn version() -> &'static str {
    static VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VERSION.get_or_init(|| {
        use seedpipe_types::build;
        version_line(build::VERSION, build::COMMIT, build::DATE)
    })
}

fn version_line(version: &str, commit: Option<&str>, date: Option<&str>) -> String {
    let platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    seedpipe_types::build::describe_with(version, commit, date, Some(&platform))
}

#[derive(clap::Args, Clone)]
struct Common {
    /// Dial a BitTorrent peer directly at IP:PORT. Repeat to add more peers.
    #[arg(long = "peer", value_name = "IP:PORT", help_heading = "Peer discovery")]
    peers: Vec<SocketAddr>,
    /// Disable DHT peer discovery. Trackers and explicit peers can still be used.
    #[arg(long, help_heading = "Peer discovery")]
    no_dht: bool,
    /// Ask only the trackers the torrent names, not the built-in public ones.
    #[arg(long, help_heading = "Peer discovery")]
    no_public_trackers: bool,
    /// Disable UPnP mapping of the BitTorrent port.
    #[arg(long, help_heading = "Peer discovery")]
    no_upnp: bool,
    /// Disable NAT-PMP and PCP mapping of the BitTorrent port.
    #[arg(long, help_heading = "Peer discovery")]
    no_natpmp: bool,
    /// Disable local service discovery (BEP 14 multicast on the LAN).
    #[arg(long, help_heading = "Peer discovery")]
    no_lsd: bool,
    /// Maximum time to wait for magnet or info-hash metadata.
    #[arg(
        long,
        value_name = "SECONDS",
        default_value_t = 60,
        help_heading = "Peer discovery"
    )]
    metadata_timeout: u64,
    #[command(flatten)]
    egress: daemon::EgressArgs,
    #[command(flatten)]
    limits: RateLimitArgs,
    /// Refuse peers whose address is on this IP blocklist file.
    ///
    /// P2P (PeerGuardian) or eMule DAT ranges, CIDR blocks or single addresses,
    /// one per line; unpack compressed lists first.
    #[cfg(feature = "blocklist")]
    #[arg(
        long,
        value_name = "PATH",
        env = "SEEDPIPE_BLOCKLIST",
        help_heading = "Peer discovery"
    )]
    blocklist: Option<std::path::PathBuf>,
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
        help_heading = "Peer discovery"
    )]
    encryption: Option<EncryptionPolicy>,
}

/// `--encryption` values.
#[cfg(feature = "mse")]
#[derive(clap::ValueEnum, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum EncryptionPolicy {
    Off,
    Prefer,
    Require,
}

#[cfg(feature = "mse")]
impl From<EncryptionPolicy> for seedpipe_engine::Encryption {
    fn from(policy: EncryptionPolicy) -> Self {
        match policy {
            EncryptionPolicy::Off => Self::Off,
            EncryptionPolicy::Prefer => Self::Prefer,
            EncryptionPolicy::Require => Self::Require,
        }
    }
}

/// `path` if it names a file: the engine reads it only when first needed, so a
/// wrong path is reported at launch instead.
#[cfg(feature = "blocklist")]
fn blocklist_file(path: Option<std::path::PathBuf>) -> Result<Option<std::path::PathBuf>, String> {
    match path {
        Some(path) if !path.is_file() => {
            Err(format!("blocklist {}: not a readable file", path.display()))
        }
        path => Ok(path),
    }
}

/// Engine-wide transfer rate limits.
#[derive(clap::Args, Clone, Copy, Default)]
struct RateLimitArgs {
    /// Limit downloads to this many KiB/s over all torrents (0 = no limit).
    ///
    /// At least 16 when set. Blocks a stream needs right away are let through
    /// first; see docs/guide.md. The web console and the settings API can change it
    /// while running unless it is set here.
    #[arg(
        long,
        value_name = "KIB_PER_SEC",
        env = "SEEDPIPE_DOWNLOAD_LIMIT",
        help_heading = "Bandwidth"
    )]
    download_limit: Option<u32>,
    /// Limit uploads to this many KiB/s over all torrents (0 = no limit).
    ///
    /// At least 16 when set.
    #[arg(
        long,
        value_name = "KIB_PER_SEC",
        env = "SEEDPIPE_UPLOAD_LIMIT",
        help_heading = "Bandwidth"
    )]
    upload_limit: Option<u32>,
}

impl RateLimitArgs {
    /// Why the limits are out of range, if they are.
    fn check(self) -> Result<(), String> {
        seedpipe_engine::EngineSettings {
            download_limit_kib: self.download_limit,
            upload_limit_kib: self.upload_limit,
            ..Default::default()
        }
        .validate()
    }

    /// Set `cfg`'s limits, or say why they are out of range.
    fn apply(self, cfg: &mut EngineConfig) -> Result<(), String> {
        self.check()?;
        if let Some(kib) = self.download_limit {
            cfg.download_limit = u64::from(kib) << 10;
        }
        if let Some(kib) = self.upload_limit {
            cfg.upload_limit = u64::from(kib) << 10;
        }
        Ok(())
    }
}

#[derive(Subcommand)]
enum ResumeAction {
    /// Forget where a file stopped, so it plays from the start, and that it
    /// was watched.
    Clear {
        /// The torrent: an info hash, a unique prefix of one, or its whole name or title.
        #[arg(value_name = "TORRENT")]
        torrent: String,
        /// Zero-based file index from seedpipe resume or files.
        file: u32,
        #[command(flatten)]
        remote: daemon::RemoteArgs,
    },
}

#[derive(Subcommand)]
enum ConfigAction {
    /// Print the effective settings and where each comes from.
    ///
    /// The client settings the daemon commands use, and what serve takes from
    /// the environment, the config file and its defaults (options given to
    /// serve override these). Tokens are never shown. With --remote, a running
    /// daemon's engine settings instead: running, saved and default.
    #[command(
        after_long_help = "The config file is JSON. Client commands read its \"client\" section:
  {\"client\": {\"server\": \"https://nas.lan:8443\", \"token\": \"...\", \"player\": \"mpv\"},
   \"listen\": \"0.0.0.0:7373\", \"cache\": \"128MiB\"}
Without client.server, clients use the address of listen (over loopback),
and for a loopback server the file's own token."
    )]
    Show {
        /// Ask the daemon for its engine settings (GET /api/v1/settings).
        #[arg(long)]
        remote: bool,
        /// Print JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        connection: daemon::RemoteArgs,
    },
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the long-lived torrent daemon.
    ///
    /// Serve HTTP media and the control API. Use add, ls, files, edit, status,
    /// playback, and rm to manage the daemon. Stop it with seedpipe stop,
    /// Ctrl-C, SIGTERM or SIGHUP, or on Windows by closing its console window.
    /// Run it in the background with seedpipe service install.
    #[command(after_long_help = "Examples
  seedpipe serve --web-ui
  seedpipe serve --profile tv
  seedpipe serve --https-listen 127.0.0.1:8443 --tls-cert cert.pem --tls-key key.pem
  SEEDPIPE_TOKEN=... seedpipe serve --listen 0.0.0.0:7373 --lan-control --no-web-ui

  # Then, from another device (--allow-http is an option of the client
  # commands, such as ls and status, not of serve):
  seedpipe ls --server http://192.168.1.50:7373 --token XXXX-XXXX --allow-http")]
    Serve(Box<daemon::ServeOptions>),
    /// Add a torrent to a running daemon.
    ///
    /// Use a BitTorrent v1 source. If the torrent is already registered, the
    /// daemon returns its existing details. Use edit to update those details.
    Add {
        /// A v1 magnet URI, info hash (hex or base32), local .torrent file,
        /// HTTP(S) URL of a .torrent, or - to read one from standard input.
        #[arg(value_name = "SOURCE")]
        link: String,
        /// Add it to play without keeping it.
        ///
        /// The daemon never saves it or its resume positions, and removes it
        /// 5 minutes after its last use. A player paused for about 10 minutes
        /// no longer counts as use. Add it again without this option to keep
        /// it. A torrent already in the library stays there.
        #[arg(long)]
        temporary: bool,
        #[command(flatten)]
        details: daemon::AddDetails,
        #[command(flatten)]
        remote: daemon::RemoteArgs,
        #[command(flatten)]
        output: daemon::Output,
    },
    /// Edit a registered torrent's category, titles, or artwork links.
    ///
    /// Supply at least one field. Omitted fields keep their values. Use
    /// --category none or an empty string for a title or URL to clear that field.
    Edit {
        /// The torrent: an info hash, a unique prefix of one, or its whole name or title.
        #[arg(value_name = "TORRENT")]
        torrent: String,
        #[command(flatten)]
        details: daemon::AddDetails,
        #[command(flatten)]
        remote: daemon::RemoteArgs,
        #[command(flatten)]
        output: daemon::Output,
    },
    /// List registered torrents, including torrents restored from disk.
    Ls {
        /// Show only one category (movie, series, music, other, or none).
        #[arg(long, value_name = "CATEGORY")]
        category: Option<seedpipe_engine::TorrentCategory>,
        /// Search display titles, original titles, torrent names, or info hashes.
        ///
        /// Case, accents and separators are ignored, and every word must match. Can be combined
        /// with --category.
        #[arg(long, value_name = "TEXT")]
        search: Option<String>,
        #[command(flatten)]
        remote: daemon::RemoteArgs,
        #[command(flatten)]
        output: daemon::Output,
    },
    /// Print a playback URL for one file or the torrent's M3U playlist.
    ///
    /// With token authentication enabled, the URL is signed for read-only playback.
    /// Give the URL to a player such as VLC or mpv.
    Playback {
        /// The torrent: an info hash, a unique prefix of one, or part of its title.
        #[arg(value_name = "TORRENT")]
        torrent: String,
        /// A file index from seedpipe files, or a unique part of the file's
        /// name. Omit for the M3U playlist.
        #[arg(long, value_name = "INDEX_OR_NAME")]
        file: Option<String>,
        /// Signed playback URL lifetime in seconds (default 14400, range 1–43200).
        ///
        /// Players re-check the URL on every seek, so it must outlast viewing.
        ///
        /// Applies when the daemon uses token authentication. Unsigned URLs have no expiry.
        #[arg(long, value_name = "SECONDS")]
        ttl: Option<u64>,
        /// HTTP(S) address reachable by the player. Defaults to --server.
        ///
        /// Set this when a player reaches the daemon through a different address
        /// from the one used by the control CLI.
        #[arg(long, value_name = "URL")]
        base_url: Option<reqwest::Url>,
        /// Buffer before printing the URL: auto or seconds of media; 0 = off.
        ///
        /// Auto waits just long enough for the connection: a few seconds when
        /// it is fast, longer when it is slow. Requires --file. Progress goes to stderr; the URL is printed once the
        /// daemon holds the target. Ctrl-C stops buffering and prints nothing.
        #[arg(
            long,
            value_name = "auto|SECS",
            default_value = "0",
            value_parser = parse_buffer,
            requires = "file"
        )]
        prebuffer: BufferAsk,
        #[command(flatten)]
        remote: daemon::RemoteArgs,
    },
    /// Inspect daemon health or a torrent's peers, cache, and streams.
    Status {
        /// The torrent: an info hash, a unique prefix of one, or part of its
        /// title. Omit for daemon-wide status.
        #[arg(value_name = "TORRENT")]
        torrent: Option<String>,
        /// Refresh roughly once per second until interrupted.
        ///
        /// Retries transient failures with backoff and honors Retry-After when available.
        #[arg(long)]
        watch: bool,
        /// Print JSON. With --watch, print one JSON snapshot per line.
        #[arg(long)]
        json: bool,
        /// Print the torrent's scheduler report for diagnosing stalls.
        ///
        /// Plain text in an unstable format. Requires a torrent.
        #[arg(long, requires = "torrent", conflicts_with_all = ["watch", "json"])]
        debug: bool,
        #[command(flatten)]
        remote: daemon::RemoteArgs,
    },
    /// List a registered torrent's files: index, size, resume mark and path.
    ///
    /// The index is what playback --file takes. The resume column is the time a
    /// player stopped at, or how far (by bytes) the last stream got.
    Files {
        /// The torrent: an info hash, a unique prefix of one, or part of its title.
        #[arg(value_name = "TORRENT")]
        torrent: String,
        /// Print the daemon's JSON file list.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        remote: daemon::RemoteArgs,
    },
    /// List files that stopped part-way, newest first (Continue watching).
    ///
    /// The resume column is the time to resume at (~ when estimated from how
    /// far the stream got and the file's duration), else how far in by bytes.
    /// Finished files are left out. Forget one with resume clear.
    #[command(after_long_help = "Examples
  seedpipe resume
  seedpipe resume --limit 5 --json
  seedpipe resume clear 0123456789abcdef0123456789abcdef01234567 0")]
    // Options go after `clear`: before it they would belong to the list and be
    // dropped, sending the DELETE to the default server instead.
    #[command(args_conflicts_with_subcommands = true)]
    Resume {
        #[command(subcommand)]
        action: Option<ResumeAction>,
        /// Show at most this many files (the server caps it at 100).
        #[arg(long, value_name = "COUNT", default_value_t = 20)]
        limit: u32,
        /// Print the daemon's JSON list.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        remote: daemon::RemoteArgs,
    },
    /// Remove a registered torrent and stop its active streams.
    Rm {
        /// The torrent: an info hash, a unique prefix of one, or its whole name or title.
        #[arg(value_name = "TORRENT")]
        torrent: String,
        #[command(flatten)]
        remote: daemon::RemoteArgs,
    },
    /// Play a registered torrent's file, resuming where it stopped.
    ///
    /// Picks the torrent by info hash, hash prefix or title, and the file by
    /// index or name; without one, the file that stopped part-way most
    /// recently, else the next episode, the first episode or the main
    /// feature. Prints the playback URL, or with --exec starts a player on it
    /// and waits for it to exit.
    #[command(after_long_help = "Examples
  seedpipe play 'the show' E03 --exec mpv
  seedpipe play 3fa9 --start-over --exec 'vlc --fullscreen {url}'
  seedpipe play movie --exec 'open -a IINA'
  seedpipe play 'magnet:?xt=urn:btih:…' --temporary --exec mpv")]
    Play {
        /// The torrent: an info hash, a unique prefix of one, or part of its
        /// title; or a source to add first (a magnet, a .torrent file or URL, or -).
        #[arg(value_name = "TORRENT")]
        torrent: String,
        /// A file index from seedpipe files, or a unique part of the file's name.
        #[arg(value_name = "FILE")]
        file: Option<String>,
        /// Play a source without keeping it in the library.
        ///
        /// The daemon never saves it or its resume positions, and removes it
        /// 5 minutes after its last use. While a player started with --exec
        /// runs, even paused, it stays; with a printed URL, or a command that
        /// exits at once, a pause of about 10 minutes loses it. TORRENT must
        /// be a source to add, which here includes an info hash. A torrent
        /// already in the library stays there.
        #[arg(long)]
        temporary: bool,
        /// Play from the beginning instead of where the file stopped.
        #[arg(long)]
        start_over: bool,
        /// Start a player on the URL, e.g. 'mpv {url}', and wait for it to exit.
        ///
        /// {url} is replaced by the URL (appended when absent) and {start} by
        /// the resume point in whole seconds. Without {start}, mpv, VLC, IINA
        /// and MPlayer get their own start option. The command is split into
        /// words like a shell would (see stream --exec), but runs without one.
        #[arg(long, value_name = "COMMAND", env = "SEEDPIPE_PLAYER")]
        exec: Option<String>,
        /// Signed playback URL lifetime in seconds (default 14400, range 1–43200).
        #[arg(long, value_name = "SECONDS")]
        ttl: Option<u64>,
        /// HTTP(S) address reachable by the player. Defaults to --server.
        #[arg(long, value_name = "URL")]
        base_url: Option<reqwest::Url>,
        /// Buffer from the resume point first: auto or seconds of media; 0 = off.
        ///
        /// Auto waits just long enough for the connection: a few seconds when
        /// it is fast, longer when it is slow.
        #[arg(
            long,
            value_name = "auto|SECS",
            default_value = "auto",
            value_parser = parse_buffer
        )]
        prebuffer: BufferAsk,
        #[command(flatten)]
        remote: daemon::RemoteArgs,
    },
    /// Show where settings come from: the config file, environment and defaults.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Stop a running daemon gracefully.
    ///
    /// Asks the daemon to finish its streams, save its state and exit, and
    /// waits until it is gone. A daemon run by `seedpipe service install`
    /// stays stopped until the next login or `seedpipe service install`; the
    /// service manager's own stop works too.
    Stop {
        #[command(flatten)]
        remote: daemon::RemoteArgs,
    },
    /// Print a one-time code and QR code that pair a phone with the web console.
    ///
    /// The phone opens the console on the daemon's LAN address and is signed in
    /// without typing the token. A code works once, for five minutes, and a new
    /// one replaces it. The daemon needs --web-ui, a token and --lan-control on a
    /// LAN --listen address.
    #[cfg(feature = "web-ui")]
    Pair {
        /// The console's address as the phone reaches it, e.g.
        /// http://192.168.1.5:7373. Defaults to --server, with a loopback host
        /// replaced by this machine's LAN address. (--url names the server,
        /// as for every client command.)
        #[arg(long, value_name = "URL")]
        console_url: Option<reqwest::Url>,
        #[command(flatten)]
        remote: daemon::RemoteArgs,
    },
    /// List the apps asking for access, such as Lampa, or allow one.
    ///
    /// An app asks instead of having you type the token, and shows a two-digit
    /// number. Allow it by that number and it gets the token. A request waits
    /// five minutes. The web console shows the same requests.
    Access {
        /// The number the app shows; without it, the requests are listed.
        #[arg(value_name = "NUMBER", value_parser = clap::value_parser!(u8).range(10..=99))]
        number: Option<u8>,
        /// Refuse the app instead.
        #[arg(long, requires = "number")]
        deny: bool,
        #[command(flatten)]
        remote: daemon::RemoteArgs,
    },
    /// Run serve in the background: a systemd user unit or a launchd agent.
    ///
    /// The service starts at login and restarts after a crash, not after
    /// seedpipe stop. Windows: see docs/guide.md for NSSM.
    Service {
        #[command(subcommand)]
        action: service::ServiceAction,
    },
    /// Check this machine and the daemon the client commands reach.
    ///
    /// On this machine: the config file, whether serve's HTTP and BitTorrent
    /// ports are free, the state directory (writable, free space), the
    /// open-file limit against the peer target, and the cache against
    /// available memory, all with the settings serve would take from the
    /// environment and the config file. Of the daemon: whether it answers,
    /// accepts the token, its version, persistence and BitTorrent port.
    /// Exits 1 when a check fails; a daemon not running where none was named
    /// is no failure.
    #[command(after_long_help = "Examples
  seedpipe doctor
  seedpipe doctor --profile tv --json
  seedpipe doctor --server http://192.168.1.50:7373 --token XXXX-XXXX --allow-http")]
    Doctor {
        /// Profile to check against (default: the one serve would use). Use tv
        /// for the lower-memory defaults.
        #[arg(long, value_enum)]
        profile: Option<daemon::Profile>,
        /// Print the checks as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        connection: daemon::RemoteArgs,
    },
    /// Show torrent metadata and the file indices used by stream and playback.
    Info {
        /// A v1 magnet URI, info hash (hex or base32), local .torrent file,
        /// HTTP(S) URL of a .torrent, or - to read one from standard input.
        #[arg(value_name = "SOURCE")]
        link: String,
        /// Print metadata and file entries as JSON.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        common: Common,
    },
    /// Serve one torrent over HTTP and print a file or playlist URL.
    ///
    /// Runs a temporary server for this torrent. Open the printed URL in a player.
    /// Stop it with Ctrl-C. When using --exec, the server also stops when the player
    /// exits, unless the command exits at once (a launcher such as open or xdg-open).
    #[command(after_long_help = "Examples
  seedpipe stream season.torrent --file S01E03
  seedpipe stream season.torrent --playlist --exec 'mpv {url}'
  seedpipe stream movie.torrent --listen 127.0.0.1:0 --print-url")]
    Stream {
        /// A v1 magnet URI, info hash (hex or base32), local .torrent file,
        /// HTTP(S) URL of a .torrent, or - to read one from standard input.
        #[arg(value_name = "SOURCE")]
        link: String,
        /// Stream a file by its zero-based index or a unique part of its name.
        ///
        /// Use seedpipe info to find indices. With several media files, seedpipe
        /// prompts on a terminal or automatically selects the first episode or
        /// a distinctly larger file. Conflicts with --largest and --playlist.
        #[arg(long, value_name = "INDEX_OR_NAME", conflicts_with_all = ["largest", "playlist"])]
        file: Option<String>,
        /// Stream the largest file in the torrent. Conflicts with --file and --playlist.
        #[arg(long, conflicts_with = "playlist")]
        largest: bool,
        /// Serve an M3U playlist of the torrent's media files.
        ///
        /// Files use natural name order. Conflicts with --file and --largest.
        #[arg(long)]
        playlist: bool,
        /// HTTP bind address (default 127.0.0.1:7373, or a free port when that is taken).
        ///
        /// Use port 0 to select a free port automatically. An address given here
        /// must be free.
        #[arg(long, value_name = "IP:PORT")]
        listen: Option<SocketAddr>,
        /// RAM budget for torrent payload cache, e.g. 64MiB or 128MB.
        ///
        /// A bare number means bytes. The engine may raise the budget to fit four pieces.
        #[arg(long, value_name = "SIZE", default_value = "64MiB", value_parser = parse_size)]
        cache: u64,
        /// Most the cache may grow to while the stream downloads flat out, e.g.
        /// 256MiB, or off.
        ///
        /// The cache grows in steps toward this total while the player's reads
        /// are download-bound and more readahead helps, only as far as half the
        /// memory available beyond 1 GiB (never on a host under 2 GiB), and
        /// shrinks back to --cache about 10 s after. A value at or under
        /// --cache is off.
        #[arg(long, value_name = "SIZE|off", default_value = "256MiB", value_parser = parse_burst)]
        cache_burst: u64,
        /// Target number of connected BitTorrent peers.
        #[arg(
            long = "peer-target",
            alias = "peers-target",
            value_name = "COUNT",
            default_value_t = 80,
            value_parser = parse_peers
        )]
        peers_target: usize,
        /// Concurrent outbound peer connection attempts per torrent; up to twice as
        /// many while it has few peers and earlier attempts get no answer.
        #[arg(long, value_name = "COUNT", default_value_t = 32)]
        dial_concurrency: usize,
        /// Keep cached pieces and peers for this long once no player is reading
        /// (the last one closed, or every one paused with --keep-warm 0).
        #[arg(long, value_name = "SECONDS", default_value_t = 3)]
        sleep_after: u32,
        /// Keep the torrent warm this long while every player is paused.
        ///
        /// It keeps its 8 best peers and its cached pieces meanwhile, then
        /// sleeps, keeping only what the paused players read next. 0 turns the
        /// warm phase off: a paused torrent sleeps after --sleep-after.
        #[arg(long, value_name = "SECONDS", default_value_t = 300)]
        keep_warm: u32,
        /// Buffer before the player starts: auto or seconds of media; 0 = off.
        ///
        /// Auto waits just long enough for the connection: a few seconds when
        /// it is fast, longer when it is slow. --exec starts the player once the buffer is full; the live status
        /// shows progress meanwhile and warns when the connection is too slow
        /// for smooth playback. With a playlist, the first file is buffered.
        /// With --print-url, the URL is printed at once and buffering runs in
        /// the background.
        #[arg(
            long,
            value_name = "auto|SECS",
            default_value = "auto",
            value_parser = parse_buffer
        )]
        prebuffer: BufferAsk,
        /// Print the playback URL without prompts, stream notices, or live status.
        ///
        /// File selection is automatic unless --file, --largest, or --playlist is supplied.
        /// Logging follows --verbose and --log-file.
        #[arg(long)]
        print_url: bool,
        /// Suppress periodic playback and peer statistics on stderr.
        #[arg(short, long)]
        quiet: bool,
        /// Launch a player command, e.g. 'mpv {url}'.
        ///
        /// Replace {url} with the playback URL, or append the URL if the placeholder
        /// is absent. The command is split into words like a shell would, so quote a
        /// path with spaces, e.g. '"/Applications/My Player/play" {url}', but it runs
        /// without a shell. On Windows only double quotes group and backslashes are
        /// ordinary path characters. A command that exits successfully within 5 s,
        /// such as open -a VLC or xdg-open, is taken as a launcher: the server then
        /// keeps running until stopped.
        #[arg(long, value_name = "COMMAND")]
        exec: Option<String>,
        /// Require a shared token and generate a signed playback URL.
        ///
        /// Prefer setting SEEDPIPE_TOKEN in the environment to keep it out of command-line arguments.
        #[arg(
            long,
            env = "SEEDPIPE_TOKEN",
            hide_env_values = true,
            value_parser = clap::builder::NonEmptyStringValueParser::new()
        )]
        token: Option<String>,
        /// Signed playback URL lifetime in seconds (range 1–43200).
        ///
        /// Applies when --token or SEEDPIPE_TOKEN is set. Unsigned URLs have no expiry.
        #[arg(long = "ttl", alias = "playback-ttl", value_name = "SECONDS", default_value_t = 14400, value_parser = clap::value_parser!(u64).range(1..=seedpipe_httpd::MAX_PLAYBACK_TTL_SECS))]
        playback_ttl: u64,
        #[command(flatten)]
        common: Common,
    },
}

/// `64MiB`, `512MB`, `1GiB`, or plain bytes.
fn parse_size(s: &str) -> Result<u64, String> {
    let s = s.trim();
    let split = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    let n: u64 = num.parse().map_err(|_| format!("bad size: {s}"))?;
    let mult: u64 = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "kb" => 1_000,
        "kib" => 1 << 10,
        "m" | "mb" => 1_000_000,
        "mib" => 1 << 20,
        "g" | "gb" => 1_000_000_000,
        "gib" => 1 << 30,
        u => return Err(format!("unknown size unit: {u}")),
    };
    n.checked_mul(mult)
        .ok_or_else(|| format!("size too large: {s}"))
}

/// A peer target: with none, nothing would ever download.
fn parse_peers(s: &str) -> Result<usize, String> {
    match s.trim().parse() {
        Ok(0) => Err("at least 1 peer is needed".to_owned()),
        Ok(peers) => Ok(peers),
        Err(_) => Err(format!("not a number of peers: {s}")),
    }
}

/// A cache burst size ([`parse_size`]), or `off` (0).
fn parse_burst(s: &str) -> Result<u64, String> {
    if s.trim().eq_ignore_ascii_case("off") {
        Ok(0)
    } else {
        parse_size(s)
    }
}

/// `--prebuffer`: `auto` (any case), or a non-negative, finite number of
/// seconds (0 = off).
fn parse_buffer(s: &str) -> Result<BufferAsk, String> {
    let t = s.trim();
    if t.eq_ignore_ascii_case("auto") {
        return Ok(BufferAsk::Auto);
    }
    match t.parse::<f64>() {
        Ok(v) if v.is_finite() && v >= 0.0 => Ok(BufferAsk::Secs(v)),
        _ => Err(format!(
            "expected auto or a non-negative number of seconds: {s}"
        )),
    }
}

/// Whether `ask` buffers at all (0 seconds is off).
pub(crate) fn buffers(ask: BufferAsk) -> bool {
    !matches!(ask, BufferAsk::Secs(s) if s <= 0.0)
}

/// Where logs go.
enum LogTo {
    /// Stderr (around the live status block when it is on).
    Stderr,
    File(std::path::PathBuf),
}

/// Whether `stream` will redraw its status block in place.
fn live_status(cmd: &Cmd) -> bool {
    matches!(
        cmd,
        Cmd::Stream {
            quiet: false,
            print_url: false,
            exec: None,
            ..
        }
    ) && status::ansi()
}

fn log_target(cli: &Cli) -> LogTo {
    let live = live_status(&cli.cmd);
    match &cli.log_file {
        Some(p) if p.as_os_str() == "-" => LogTo::Stderr,
        Some(p) => LogTo::File(p.clone()),
        None if live => daemon::default_log_path().map_or(LogTo::Stderr, LogTo::File),
        None => LogTo::Stderr,
    }
}

/// Set up logging; returns the log file in use, if any.
fn init_logs(verbose: u8, to: LogTo, live: bool) -> Option<std::path::PathBuf> {
    use tracing_subscriber::{filter::LevelFilter, filter::Targets, fmt, prelude::*};
    let to_file = matches!(to, LogTo::File(_));
    // A file does not clutter anything: it gets info by default.
    let level = match verbose + u8::from(to_file) {
        0 => LevelFilter::WARN,
        1 => LevelFilter::INFO,
        2 => LevelFilter::DEBUG,
        _ => LevelFilter::TRACE,
    };
    // Our crates at the chosen level; dependencies (DHT, trackers) only from -vvv.
    let deps = if verbose >= 3 {
        level
    } else {
        LevelFilter::WARN
    };
    let filter = Targets::new()
        .with_default(deps)
        .with_target("seedpipe", level)
        .with_target("seedpipe_engine", level)
        .with_target("seedpipe_httpd", level)
        .with_target("seedpipe_discovery", level)
        .with_target("seedpipe_wire", level);
    let (file_layer, path) = match to {
        LogTo::File(path) => {
            let opened = path
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| {
                    std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&path)
                });
            match opened {
                Ok(f) => (
                    Some(
                        fmt::layer()
                            .with_ansi(false)
                            .with_writer(std::sync::Mutex::new(f))
                            .with_filter(filter.clone()),
                    ),
                    Some(path),
                ),
                Err(e) => {
                    eprintln!("seedpipe: cannot open log file {}: {e}", path.display());
                    (None, None)
                }
            }
        }
        _ => (None, None),
    };
    // With the live block on (stderr chosen, or the file failed), print around it.
    let around = live;
    let stderr_layer = (file_layer.is_none() && path.is_none()).then(|| {
        fmt::layer()
            .with_writer(move || -> Box<dyn std::io::Write> {
                if around {
                    Box::new(status::LogWriter)
                } else {
                    Box::new(std::io::stderr())
                }
            })
            .with_filter(filter)
    });
    let _ = tracing_subscriber::registry()
        .with(file_layer)
        .with(stderr_layer)
        .with(live.then_some(status::EventsLayer))
        // Filtered, so this layer does not turn on the levels below WARN for
        // everyone (`tracing::enabled!` would then say yes to DEBUG).
        .with(RecentLog.with_filter(LevelFilter::WARN))
        .try_init();
    path
}

/// Hands every warning and error to the web console's About (Recent
/// warnings), whatever the log level and wherever the log itself goes. Add it
/// with a WARN filter: it keeps whatever it is given.
struct RecentLog;

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for RecentLog {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        let meta = event.metadata();
        let mut line = status::Line::default();
        event.record(&mut line);
        seedpipe_httpd::recent::note_log(
            *meta.level() == tracing::Level::ERROR,
            &format!("{}: {}{}", meta.target(), line.0, line.1),
        );
    }
}

fn main() -> ExitCode {
    seedpipe::host::mark_start();
    seedpipe_engine::install_crypto_provider();
    seedpipe::host::raise_fd_limit();
    let cli = Cli::parse();
    let live = live_status(&cli.cmd);
    let log_file = init_logs(cli.verbose, log_target(&cli), live);
    if live && let Some(p) = &log_file {
        eprintln!("logs: {}", p.display());
    }
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(std::thread::available_parallelism().map_or(2, |n| n.get().min(4)))
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("seedpipe: cannot start the runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    match rt.block_on(run(cli.cmd)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            eprintln!("seedpipe: {}", failure.message);
            ExitCode::from(failure.code)
        }
    }
}

/// The engine settings of `info` and `stream`; an error for an egress this
/// build cannot honour, or for limits out of range.
fn config(common: &Common) -> Result<EngineConfig, String> {
    let mut cfg = EngineConfig {
        dht: !common.no_dht,
        public_trackers: !common.no_public_trackers,
        upnp: !common.no_upnp,
        natpmp: !common.no_natpmp,
        lsd: !common.no_lsd,
        metadata_timeout: Duration::from_secs(common.metadata_timeout),
        ..EngineConfig::default()
    };
    common.egress.clone().apply(&mut cfg)?;
    common.limits.apply(&mut cfg)?;
    #[cfg(feature = "blocklist")]
    {
        cfg.blocklist = blocklist_file(common.blocklist.clone())?;
    }
    #[cfg(feature = "mse")]
    if let Some(policy) = common.encryption {
        cfg.encryption = policy.into();
    }
    Ok(cfg)
}

/// Run a command; the error carries its exit status (see docs/guide.md).
async fn run(cmd: Cmd) -> Result<(), daemon::Failure> {
    match cmd {
        Cmd::Serve(options) => daemon::serve(*options).await.map_err(Into::into),
        Cmd::Add {
            link,
            temporary,
            details,
            remote,
            output,
        } => {
            remote
                .connect()?
                .add(link, details, temporary, output)
                .await
        }
        Cmd::Edit {
            torrent,
            details,
            remote,
            output,
        } => {
            let remote = remote.connect()?;
            let hash = remote.resolve(&torrent, Naming::Exact).await?;
            remote.edit(hash, details, output).await
        }
        Cmd::Ls {
            category,
            search,
            remote,
            output,
        } => remote.connect()?.list(category, search, output).await,
        Cmd::Playback {
            torrent,
            file,
            ttl,
            base_url,
            prebuffer,
            remote,
        } => {
            remote
                .connect()?
                .playback(&torrent, file.as_deref(), ttl, base_url, prebuffer)
                .await
        }
        Cmd::Status {
            torrent: Some(torrent),
            debug: true,
            remote,
            ..
        } => {
            let remote = remote.connect()?;
            remote
                .debug(remote.resolve(&torrent, Naming::Loose).await?)
                .await
        }
        Cmd::Status {
            torrent,
            watch,
            json,
            remote,
            ..
        } => {
            let remote = remote.connect()?;
            let hash = match torrent {
                Some(torrent) => Some(remote.resolve(&torrent, Naming::Loose).await?),
                None => None,
            };
            remote_status::run(&remote, hash, watch, json).await
        }
        Cmd::Files {
            torrent,
            json,
            remote,
        } => {
            let remote = remote.connect()?;
            remote
                .files(remote.resolve(&torrent, Naming::Loose).await?, json)
                .await
        }
        Cmd::Resume {
            action:
                Some(ResumeAction::Clear {
                    torrent,
                    file,
                    remote,
                }),
            ..
        } => {
            let remote = remote.connect()?;
            remote
                .resume_clear(remote.resolve(&torrent, Naming::Exact).await?, file)
                .await
        }
        Cmd::Resume {
            action: None,
            limit,
            json,
            remote,
        } => remote.connect()?.resume_list(limit, json).await,
        Cmd::Rm { torrent, remote } => {
            let remote = remote.connect()?;
            remote
                .remove(remote.resolve(&torrent, Naming::Exact).await?)
                .await
        }
        Cmd::Stop { remote } => remote.connect()?.stop().await,
        Cmd::Service { action } => service::run(action),
        #[cfg(feature = "web-ui")]
        Cmd::Pair {
            console_url,
            remote,
        } => remote.connect()?.pair(console_url).await,
        Cmd::Access {
            number,
            deny,
            remote,
        } => {
            remote
                .connect()?
                .access(number.map(|number| (number, !deny)))
                .await
        }
        Cmd::Play {
            torrent,
            file,
            temporary,
            start_over,
            exec,
            ttl,
            base_url,
            prebuffer,
            remote,
        } => {
            let remote = remote.connect()?;
            let exec = exec.or_else(|| remote.player().map(str::to_owned));
            remote
                .play(play::Play {
                    torrent,
                    file,
                    temporary,
                    start_over,
                    exec,
                    ttl,
                    base_url,
                    prebuffer,
                })
                .await
        }
        Cmd::Config {
            action:
                ConfigAction::Show {
                    remote: true,
                    json,
                    connection,
                },
        } => config::show_remote(&connection.connect()?, json).await,
        Cmd::Config {
            action: ConfigAction::Show {
                json, connection, ..
            },
        } => config::show(&connection, json),
        Cmd::Doctor {
            profile,
            json,
            connection,
        } => doctor::run(profile, json, connection).await,
        Cmd::Info { link, json, common } => {
            let cfg = config(&common)?;
            let link = source::read(&link, Some(&cfg)).await?.link;
            let meta = match &link {
                Link::Torrent(bytes) => Meta::from_torrent(bytes).map_err(|e| e.to_string())?,
                Link::Magnet { .. } => {
                    let engine = Engine::start(cfg).await;
                    let opts = AddOptions {
                        peers: common.peers.clone(),
                        ..AddOptions::default()
                    };
                    let r = engine.resolve_meta(&link, &opts).await;
                    engine.shutdown().await;
                    r.map_err(|e| e.to_string())?
                }
            };
            print_info(&meta, json);
            Ok(())
        }
        Cmd::Stream {
            link,
            file,
            largest,
            playlist,
            listen,
            cache,
            cache_burst,
            peers_target,
            dial_concurrency,
            sleep_after,
            keep_warm: warm_secs,
            prebuffer,
            print_url,
            quiet,
            exec,
            token,
            playback_ttl,
            common,
        } => {
            let cfg = config(&common)?;
            let link = source::read(&link, Some(&cfg)).await?.link;
            if let Some(cmd) = &exec {
                exec_argv(cmd, "", POSIX_WORDS)?;
            }
            // Before the engine starts: a taken address fails at once.
            let (listener, moved) = stream_listener(listen, DEFAULT_STREAM_LISTEN).await?;
            let local = listener.local_addr().map_err(|e| e.to_string())?;
            if moved && !print_url {
                eprintln!("{DEFAULT_STREAM_LISTEN} is taken; serving on {local} instead");
            }
            let engine = Engine::start(EngineConfig {
                cache_bytes: cache,
                cache_burst_bytes: cache_burst,
                peer_target: peers_target,
                dial_concurrency,
                sleep_after: std::time::Duration::from_secs(u64::from(sleep_after)),
                keep_warm: std::time::Duration::from_secs(u64::from(warm_secs)),
                ..cfg
            })
            .await;
            // The burst grows only as far as the host's memory allows, as `serve`.
            let (burst_stop, burst_watch) = tokio::sync::watch::channel(false);
            tokio::spawn(seedpipe::host::watch_burst_allowance(
                engine.clone(),
                burst_watch,
            ));
            if !print_url {
                eprintln!("resolving metadata...");
            }
            let t = engine
                .add_link(
                    &link,
                    AddOptions {
                        peers: common.peers.clone(),
                        ..AddOptions::default()
                    },
                )
                .await
                .map_err(|e| e.to_string())?;
            let auth: std::sync::Arc<dyn seedpipe_httpd::Authenticator> = match token {
                Some(t) => std::sync::Arc::new(seedpipe_httpd::TokenAuth::new(t)),
                None => std::sync::Arc::new(seedpipe_httpd::NoAuth),
            };
            let with_playback = |mut u: String, file| -> Result<String, String> {
                if let Some(q) = auth.playback_query(t.info_hash(), file, playback_ttl)? {
                    u.push('?');
                    u.push_str(&q);
                }
                Ok(u)
            };
            let media = seedpipe_httpd::media_files(t.meta());
            let playlist_url = with_playback(
                format!("http://{local}/playlist/{}.m3u", t.info_hash().as_string()),
                None,
            )?;
            let warm;
            let url = if playlist {
                if media.is_empty() {
                    return Err("the torrent has no media files for a playlist".into());
                }
                if !print_url {
                    eprintln!("{}: playlist of {} files", t.meta().name, media.len());
                    for (i, (f, path)) in media.iter().enumerate() {
                        eprintln!("  {:>3}) {path} [file {}]", i + 1, f.0);
                    }
                }
                warm = media.first().map(|m| m.0);
                playlist_url.clone()
            } else {
                let fidx =
                    choose_file(t.meta(), &media, file.as_deref(), largest, print_url).await?;
                let info = t
                    .meta()
                    .file(fidx)
                    .filter(|f| !f.padding)
                    .ok_or_else(|| format!("no file {}", fidx.0))?
                    .clone();
                warm = Some(fidx);
                if !print_url {
                    eprintln!(
                        "{}: file {} ({}, {})",
                        t.meta().name,
                        fidx.0,
                        info.path.join("/"),
                        units::size(info.len)
                    );
                    if media.len() > 1 {
                        eprintln!(
                            "playlist of all {} media files: {playlist_url}",
                            media.len()
                        );
                    }
                }
                with_playback(
                    format!("http://{local}{}", seedpipe_httpd::stream_path(&t, fidx)),
                    Some(fidx),
                )?
            };
            // One listener for the whole session, registered before the URL line:
            // a script may signal as soon as it reads it, and a signal between two
            // separately registered listeners would be lost.
            let mut shutdown = std::pin::pin!(daemon::shutdown_signal());
            println!("{url}");
            if !print_url {
                eprintln!("serving on {local}; Ctrl-C to stop");
            }
            let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
            let app =
                seedpipe_httpd::local_control(seedpipe_httpd::router_with(engine.clone(), auth));
            let server = tokio::spawn(seedpipe_httpd::serve_router(app, listener, async {
                let _ = stop_rx.await;
            }));
            // A player started by --exec owns the terminal: plain lines, no redraw.
            let live = exec.is_none();
            let show_status = !quiet && !print_url;
            let block = live && show_status && status::ansi();
            let warm = warm.filter(|_| buffers(prebuffer));
            // With --exec, status lines start after buffering (the progress line
            // owns stderr until then).
            let mut status = (show_status && (live || warm.is_none()))
                .then(|| tokio::spawn(status::run(engine.clone(), live)));
            let mut stopped = false;
            // Keeps a ready session's lease alive until a player opens the file.
            let mut keeper = None;
            if let Some(f) = warm {
                let show = if block {
                    Show::Block
                } else {
                    Show::Stderr {
                        progress: show_status,
                        // --print-url promises no notices.
                        warn: !print_url,
                        player: exec.is_some(),
                    }
                };
                if print_url && exec.is_none() {
                    let t = t.clone();
                    keeper = Some(tokio::spawn(async move {
                        if warm_up(&t, f, prebuffer, Show::Silent).await {
                            keep_warm(&t, f, Show::Silent).await;
                        }
                    }));
                } else {
                    tokio::select! {
                        () = &mut shutdown => stopped = true,
                        ready = warm_up(&t, f, prebuffer, show) => if ready {
                            let t = t.clone();
                            keeper = Some(tokio::spawn(async move { keep_warm(&t, f, show).await }));
                        }
                    }
                }
            }
            if status.is_none() && show_status {
                status = Some(tokio::spawn(status::run(engine.clone(), live)));
            }
            let mut child = match exec {
                Some(cmd) if !stopped => Some(spawn_exec(&cmd, &url)?),
                _ => None,
            };
            match child.as_mut() {
                _ if stopped => {}
                Some(c) => {
                    let started = std::time::Instant::now();
                    let opens = player_opens(&engine);
                    tokio::select! {
                        () = &mut shutdown => {}
                        status = c.wait() => if launched(&status, started.elapsed())
                            && (player_opens(&engine) == opens || player_stays(&t).await)
                        {
                            if !print_url {
                                eprintln!(
                                    "the --exec command exited at once, as a launcher does; serving until Ctrl-C"
                                );
                            }
                            shutdown.as_mut().await;
                        }
                    }
                }
                None => {
                    shutdown.await;
                }
            }
            if let Some(k) = keeper {
                k.abort();
            }
            if let Some(s) = status {
                s.abort();
                let _ = s.await;
                status::erase();
            }
            let _ = stop_tx.send(());
            let _ = burst_stop.send(true);
            if let Some(mut c) = child {
                let _ = c.start_kill();
            }
            let _ = tokio::time::timeout(Duration::from_secs(3), server).await;
            tokio::time::timeout(Duration::from_secs(5), engine.shutdown())
                .await
                .map_err(|_| "shutdown timed out".to_string())?;
            Ok(())
        }
    }
}

/// Where `warm_up` reports progress.
#[derive(Clone, Copy)]
enum Show {
    /// Nothing (`--print-url` without `--exec`).
    Silent,
    /// The live status block's banner.
    Block,
    /// Stderr: progress lines unless `progress` is off (on a terminal; else
    /// only the full-buffer line); warnings when `warn`. With `player`
    /// (`--exec`) and no progress lines on a terminal, one notice says the
    /// player is held back, and a hint follows if no data arrives.
    Stderr {
        progress: bool,
        warn: bool,
        player: bool,
    },
}

/// How often `warm_up` polls the session.
const WARM_POLL: Duration = Duration::from_millis(500);

/// How long a held-back player waits without progress before `warm_up` says so.
const WARM_HINT: Duration = Duration::from_secs(15);

/// How often a ready session is refreshed while no player has opened the file
/// (well inside the engine's 60 s lease).
const KEEP_WARM: Duration = Duration::from_secs(20);

/// Prebuffer `file` from its start as `ask` says and wait until the target
/// is held, the session ends (a player took over), or it cannot run. True when
/// the session is ready and still live (its lease then needs `keep_warm`).
async fn warm_up(t: &TorrentHandle, file: FileIdx, ask: BufferAsk, show: Show) -> bool {
    let mut p = match t.prebuffer(file, 0, ask) {
        Ok(p) => p,
        // An empty file has nothing to buffer.
        Err(seedpipe_engine::EngineError::BadRange) => return false,
        Err(e) => {
            tracing::warn!(target: "seedpipe", file = file.0, "cannot prebuffer: {e}");
            return false;
        }
    };
    let mut progress = match show {
        Show::Stderr {
            progress,
            warn: true,
            ..
        } => Some(status::Progress::new(progress)),
        _ => None,
    };
    // A quiet wait before the player starts would look like a hang; progress
    // lines show only on a terminal.
    let lines = matches!(show, Show::Stderr { progress: true, .. }) && status::ansi();
    let mut hint = match show {
        Show::Stderr { player: true, .. } if !p.ready && !lines => {
            eprintln!("buffering before starting the player; Ctrl-C to stop");
            Some((std::time::Instant::now(), p.ready_bytes))
        }
        _ => None,
    };
    let color = status::color();
    let mut live = true;
    loop {
        let pct = status::percent(p.ready_bytes, p.target_bytes, p.ready);
        let slow = p.health == StreamHealth::TooSlow;
        let auto = status::auto_label(p.auto, p.seconds);
        if let Some(pr) = progress.as_mut() {
            pr.auto(auto.clone());
            pr.update(
                pct,
                p.ready_bytes,
                p.target_bytes,
                p.download_bps,
                p.needed_bps,
                slow,
            );
            pr.memory(
                p.memory_limited,
                p.target_bytes,
                p.asked_bytes,
                p.needed_bps,
            );
        }
        if matches!(show, Show::Block) {
            let mut lines = vec![status::prebuffer_line(
                auto.as_deref(),
                pct,
                p.ready_bytes,
                p.target_bytes,
                p.download_bps,
                p.needed_bps,
            )];
            if slow {
                let warn = status::too_slow_line(p.download_bps, p.needed_bps);
                lines.push(if color {
                    format!("\x1b[31m{warn}\x1b[0m")
                } else {
                    warn
                });
            }
            status::set_banner(lines, false);
        }
        if p.ready {
            break;
        }
        if let Some((since, first)) = hint
            && since.elapsed() >= WARM_HINT
        {
            if let Some(line) = stuck_hint(first, p.ready_bytes, p.target_bytes) {
                eprintln!("{line}");
            }
            hint = None;
        }
        tokio::time::sleep(WARM_POLL).await;
        match t.prebuffer_status(file) {
            Some(next) => p = next,
            // Ended: a player opened the file, or the torrent closed.
            None => {
                live = false;
                break;
            }
        }
    }
    if let Some(pr) = progress.as_mut() {
        pr.finish();
    }
    if matches!(show, Show::Block) {
        let (on, off) = if color {
            ("\x1b[32m", "\x1b[0m")
        } else {
            ("", "")
        };
        status::set_banner(
            vec![format!(
                "{on}ready to play{off} (buffered {})",
                units::size(p.ready_bytes)
            )],
            true,
        );
    }
    live
}

/// The one-line hint for a held-back player whose buffer has not grown from
/// `first` bytes since the wait began; None when it has.
fn stuck_hint(first: u64, ready_bytes: u64, target_bytes: u64) -> Option<String> {
    if ready_bytes > first {
        None
    } else if ready_bytes == 0 {
        Some("still buffering: no data yet".into())
    } else {
        Some(format!(
            "still buffering: no progress ({}%)",
            status::percent(ready_bytes, target_bytes, false)
        ))
    }
}

/// Refresh the ready session's lease every `KEEP_WARM` until it ends. When it
/// ends without a player on the file (lease lost, torrent closed), the live
/// block's "ready" banner no longer holds and is replaced.
async fn keep_warm(t: &TorrentHandle, file: FileIdx, show: Show) {
    refresh_until_gone(KEEP_WARM, || t.prebuffer_status(file).is_some()).await;
    let player = t
        .status()
        .streams
        .iter()
        .any(|s| s.file == file && !s.prebuffer);
    if !player && matches!(show, Show::Block) {
        status::set_banner(
            vec!["buffer released; the player will start from the network".into()],
            true,
        );
    }
}

/// Call `alive` every `every` (first after one period) until it returns false.
async fn refresh_until_gone(every: Duration, mut alive: impl FnMut() -> bool) {
    let mut tick = tokio::time::interval(every);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tick.tick().await;
    loop {
        tick.tick().await;
        if !alive() {
            return;
        }
    }
}

/// Pick the file to stream (see `--file`).
async fn choose_file(
    meta: &Meta,
    media: &[(FileIdx, String)],
    sel: Option<&str>,
    largest: bool,
    quiet: bool,
) -> Result<FileIdx, String> {
    let largest_file = || {
        meta.largest_file()
            .ok_or_else(|| "the torrent has no files".to_string())
    };
    if let Some(sel) = sel {
        return match_file(meta, media, sel);
    }
    if largest || media.len() <= 1 {
        return match media.first() {
            Some((f, _)) if !largest => Ok(*f),
            _ => largest_file(),
        };
    }
    let default = default_pick(meta, media);
    if quiet || !std::io::stdin().is_terminal() {
        return Ok(media[default].0);
    }
    eprintln!("{}: {} media files", meta.name, media.len());
    for (i, (f, path)) in media.iter().enumerate() {
        let len = meta.file(*f).map_or(0, |x| x.len);
        eprintln!("  {:>3}) {path}  ({})", i + 1, units::size(len));
    }
    let n = media.len();
    let answer = tokio::task::spawn_blocking(move || {
        use std::io::Write;
        eprint!("play which? [1-{n}, Enter = {}] ", default + 1);
        let _ = std::io::stderr().flush();
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).map(|_| line)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;
    let answer = answer.trim();
    if answer.is_empty() {
        return Ok(media[default].0);
    }
    match answer.parse::<usize>() {
        Ok(k) if (1..=n).contains(&k) => Ok(media[k - 1].0),
        _ => match_file(meta, media, answer),
    }
}

/// [`seedpipe_httpd::first_file`] over `media`: the first episode or the main
/// feature. Index into `media`.
fn default_pick(meta: &Meta, media: &[(FileIdx, String)]) -> usize {
    let ordered: Vec<seedpipe_httpd::Playable<'_>> = media
        .iter()
        .map(|(f, path)| seedpipe_httpd::Playable {
            path,
            len: meta.file(*f).map_or(0, |x| x.len),
            watched: false,
        })
        .collect();
    seedpipe_httpd::first_file(&ordered).unwrap_or(0)
}

/// `--file`: an index, or a case-insensitive part of the name (media files first).
fn match_file(meta: &Meta, media: &[(FileIdx, String)], sel: &str) -> Result<FileIdx, String> {
    if let Ok(i) = sel.parse::<u32>()
        && meta.file(FileIdx(i)).is_some_and(|f| !f.padding)
    {
        return Ok(FileIdx(i));
    }
    let needle = sel.to_lowercase();
    let hits: Vec<&(FileIdx, String)> = media
        .iter()
        .filter(|(_, p)| p.to_lowercase().contains(&needle))
        .collect();
    match hits.as_slice() {
        [one] => Ok(one.0),
        [] => {
            let any: Vec<(FileIdx, String)> = meta
                .files
                .iter()
                .enumerate()
                .filter(|(_, f)| !f.padding && f.path.join("/").to_lowercase().contains(&needle))
                .map(|(i, f)| (FileIdx(i as u32), f.path.join("/")))
                .collect();
            match any.as_slice() {
                [one] => Ok(one.0),
                [] => Err(format!("no file matches \"{sel}\" (see `seedpipe info`)")),
                many => Err(ambiguous(sel, many.iter())),
            }
        }
        many => Err(ambiguous(sel, many.iter().copied())),
    }
}

fn ambiguous<'a>(sel: &str, hits: impl Iterator<Item = &'a (FileIdx, String)>) -> String {
    let list: Vec<String> = hits
        .take(10)
        .map(|(f, p)| format!("  [file {}] {p}", f.0))
        .collect();
    format!(
        "\"{sel}\" matches several files; be more specific or use the index:\n{}",
        list.join("\n")
    )
}

/// `stream`'s address when `--listen` is not given.
const DEFAULT_STREAM_LISTEN: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 7373);

/// Bind `stream`'s listener: `listen` when given, else `default`, or a free
/// port on its address when that one is taken (a running `serve` holds 7373 by
/// default), since `stream` prints its URL anyway. True when it moved.
async fn stream_listener(
    listen: Option<SocketAddr>,
    default: SocketAddr,
) -> Result<(tokio::net::TcpListener, bool), String> {
    use std::io::ErrorKind;
    let bind = |addr: SocketAddr| async move {
        tokio::net::TcpListener::bind(addr)
            .await
            .map_err(|e| (e.kind(), format!("cannot listen on {addr}: {e}")))
    };
    let addr = listen.unwrap_or(default);
    let bound = if listen.is_none() && wildcard_taken(addr.port()) {
        Err((ErrorKind::AddrInUse, String::new()))
    } else {
        bind(addr).await
    };
    match bound {
        Ok(listener) => Ok((listener, false)),
        // Windows reports a port in an excluded range as access denied.
        Err((ErrorKind::AddrInUse | ErrorKind::PermissionDenied, _)) if listen.is_none() => {
            let any = SocketAddr::new(addr.ip(), 0);
            bind(any).await.map(|l| (l, true)).map_err(|(_, e)| e)
        }
        Err((_, e)) => Err(e),
    }
}

/// Whether a listener holds `port` on the wildcard address
/// (`serve --listen 0.0.0.0:7373`), which macOS and the BSDs let a loopback
/// bind of the same port shadow without error: loopback clients such as
/// `seedpipe ls` would then reach `stream` instead. Bind only, never listen, so no firewall prompt;
/// with `SO_REUSEADDR` on Unix, as the real bind has, so the TIME_WAIT
/// connections a previous `stream` left do not count.
fn wildcard_taken(port: u16) -> bool {
    let Ok(probe) = tokio::net::TcpSocket::new_v4() else {
        return false;
    };
    #[cfg(unix)]
    let _ = probe.set_reuseaddr(true);
    let wildcard = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED), port);
    probe.bind(wildcard).is_err_and(|e| {
        matches!(
            e.kind(),
            std::io::ErrorKind::AddrInUse | std::io::ErrorKind::PermissionDenied
        )
    })
}

/// How `--exec` commands are split here: POSIX shell words, except on Windows.
const POSIX_WORDS: bool = cfg!(not(windows));

/// A `--exec` command that exits successfully within this long, unless it read
/// the stream itself, is a launcher (`open -a VLC`, `xdg-open`, `start`) that
/// handed the URL to a player.
const LAUNCHER_EXIT: Duration = Duration::from_secs(5);

/// Whether the `--exec` command that ended with `status` after `ran` may have
/// launched a player rather than being one (see `player_stays` for the rest).
fn launched(status: &std::io::Result<std::process::ExitStatus>, ran: Duration) -> bool {
    ran < LAUNCHER_EXIT && status.as_ref().is_ok_and(std::process::ExitStatus::success)
}

/// Player streams the engine has opened so far.
fn player_opens(engine: &Engine) -> u64 {
    engine
        .metrics()
        .stream_opens
        .get(seedpipe_engine::metrics::STREAM_PLAYER)
}

/// How long the streams of a quick `--exec` command that read the URL itself
/// (a probe, a player quit at once) get to close after it exits.
const CLIENT_GONE: Duration = Duration::from_secs(1);

/// After a quick, successful `--exec` exit that followed player streams: true
/// when one is still open after `CLIENT_GONE`, so a launcher's player found the
/// URL before the launcher returned; false when the command read it itself.
async fn player_stays(t: &TorrentHandle) -> bool {
    let deadline = tokio::time::Instant::now() + CLIENT_GONE;
    loop {
        if !t.status().streams.iter().any(|s| !s.prebuffer) {
            return false;
        }
        if tokio::time::Instant::now() >= deadline {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Split a `--exec` command into words as a shell would, without running one:
/// whitespace separates words and quotes keep spaces inside one. With `posix`,
/// '...' is literal, "..." takes a backslash before " \ $ and `, and a backslash
/// outside quotes escapes any character. Otherwise (Windows) only "..." quotes,
/// and a backslash is an ordinary path character.
fn split_words(cmd: &str, posix: bool) -> Result<Vec<String>, String> {
    let unterminated = || Err(format!("unterminated quote in --exec command: {cmd}"));
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = cmd.chars();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        None => return unterminated(),
                        Some('"') => break,
                        Some('\\') if posix => match chars.next() {
                            Some(e @ ('"' | '\\' | '$' | '`')) => word.push(e),
                            Some(e) => {
                                word.push('\\');
                                word.push(e);
                            }
                            None => return unterminated(),
                        },
                        Some(e) => word.push(e),
                    }
                }
            }
            '\'' if posix => {
                in_word = true;
                loop {
                    match chars.next() {
                        None => return unterminated(),
                        Some('\'') => break,
                        Some(e) => word.push(e),
                    }
                }
            }
            '\\' if posix => {
                in_word = true;
                // A trailing backslash stays as it is.
                word.push(chars.next().unwrap_or('\\'));
            }
            c => {
                in_word = true;
                word.push(c);
            }
        }
    }
    if in_word {
        words.push(word);
    }
    Ok(words)
}

/// The program and arguments `--exec` runs: `cmd`'s words with `{url}`
/// substituted, and `url` appended when `cmd` has no placeholder.
fn exec_argv(cmd: &str, url: &str, posix: bool) -> Result<Vec<String>, String> {
    let mut argv: Vec<String> = split_words(cmd, posix)?
        .into_iter()
        .map(|word| word.replace("{url}", url))
        .collect();
    if argv.is_empty() {
        return Err("empty --exec command".into());
    }
    if !cmd.contains("{url}") {
        argv.push(url.to_owned());
    }
    Ok(argv)
}

/// Run the `--exec` command for `url` without a shell.
fn spawn_exec(cmd: &str, url: &str) -> Result<tokio::process::Child, String> {
    let argv = exec_argv(cmd, url, POSIX_WORDS)?;
    let (program, args) = argv.split_first().ok_or("empty --exec command")?;
    tokio::process::Command::new(program)
        .args(args)
        .spawn()
        .map_err(|e| format!("cannot run {program}: {e}"))
}

fn json_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn print_info(meta: &Meta, json: bool) {
    let g = &meta.geometry;
    if json {
        let files: Vec<String> = meta
            .files
            .iter()
            .enumerate()
            .map(|(i, f)| {
                format!(
                    "{{\"index\":{i},\"path\":{},\"len\":{},\"offset\":{},\"padding\":{}}}",
                    json_str(&f.path.join("/")),
                    f.len,
                    f.offset,
                    f.padding
                )
            })
            .collect();
        println!(
            "{{\"info_hash\":{},\"name\":{},\"total_len\":{},\"piece_len\":{},\"pieces\":{},\"files\":[{}]}}",
            json_str(&meta.info_hash.as_string()),
            json_str(&meta.name),
            g.total_len(),
            g.piece_len(),
            g.num_pieces(),
            files.join(",")
        );
        return;
    }
    println!("name:       {}", meta.name);
    println!("info hash:  {}", meta.info_hash.as_string());
    println!(
        "size:       {} ({} bytes) in {} pieces of {}",
        units::size(g.total_len()),
        g.total_len(),
        g.num_pieces(),
        units::size(u64::from(g.piece_len()))
    );
    println!("files:");
    for (i, f) in meta.files.iter().enumerate().filter(|(_, f)| !f.padding) {
        println!("  {i:>4}  {:>14}  {}", f.len, f.path.join("/"));
    }
}

#[cfg(test)]
mod tests {
    use clap::{CommandFactory, Parser};

    use super::{BufferAsk, Cli, Cmd, EngineConfig, RateLimitArgs, parse_size, version_line};

    #[test]
    fn version_names_the_build_and_platform() {
        let platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
        assert_eq!(
            version_line("1.2.3", None, None),
            format!("1.2.3 ({platform})")
        );
        assert_eq!(
            version_line("1.2.3", Some("0123abc"), Some("2026-12-01")),
            format!("1.2.3 (0123abc 2026-12-01, {platform})")
        );
        assert_eq!(
            version_line("1.2.3", Some(" "), Some("2026-12-01")),
            format!("1.2.3 (2026-12-01, {platform})")
        );
        let rendered = Cli::command().render_version();
        assert!(
            rendered.starts_with(&format!("seedpipe {} (", env!("CARGO_PKG_VERSION"))),
            "{rendered}"
        );
        assert!(rendered.contains(&platform), "{rendered}");
    }

    #[test]
    fn cli_describes_every_visible_argument() {
        fn check(command: &clap::Command) {
            for arg in command.get_arguments().filter(|arg| !arg.is_hide_set()) {
                let help = arg.get_long_help().or_else(|| arg.get_help());
                assert!(
                    help.is_some_and(|text| !text.to_string().trim().is_empty()),
                    "{} is missing help for {}",
                    command.get_name(),
                    arg.get_id(),
                );
            }
            for subcommand in command.get_subcommands() {
                assert!(subcommand.get_about().is_some());
                check(subcommand);
            }
        }

        let mut command = Cli::command();
        command.build();
        check(&command);
    }

    #[test]
    fn rate_limit_flags_are_kib_per_second() {
        let mut cfg = EngineConfig::default();
        let args = RateLimitArgs {
            download_limit: Some(512),
            upload_limit: Some(0),
        };
        assert!(args.apply(&mut cfg).is_ok());
        assert_eq!((cfg.download_limit, cfg.upload_limit), (512 << 10, 0));
        let below = RateLimitArgs {
            download_limit: Some(8),
            upload_limit: None,
        };
        assert!(below.apply(&mut cfg).is_err());
    }

    #[cfg(feature = "mse")]
    #[test]
    fn encryption_policy_flag() {
        use clap::Parser;
        let parsed = Cli::try_parse_from(["seedpipe", "info", "x", "--encryption", "require"]);
        let Ok(Cli {
            cmd: super::Cmd::Info { common, .. },
            ..
        }) = parsed
        else {
            panic!("info --encryption require did not parse");
        };
        let cfg = super::config(&common).unwrap_or_default();
        assert_eq!(cfg.encryption, seedpipe_engine::Encryption::Require);
        assert!(Cli::try_parse_from(["seedpipe", "info", "x", "--encryption", "maybe"]).is_err());
    }

    #[cfg(feature = "blocklist")]
    #[test]
    fn a_missing_blocklist_fails_at_launch() {
        let missing = std::path::PathBuf::from("/nonexistent/seedpipe/blocklist.p2p");
        assert!(super::blocklist_file(Some(missing)).is_err());
        assert_eq!(super::blocklist_file(None), Ok(None));
    }

    #[test]
    fn resume_clear_takes_its_options_after_clear() {
        use clap::Parser;
        let parse = |args: &[&str]| Cli::try_parse_from(["seedpipe", "resume"].iter().chain(args));
        let hash = "0123456789abcdef0123456789abcdef01234567";
        assert!(
            parse(&[
                "clear",
                hash,
                "0",
                "--server",
                "http://192.0.2.1:9",
                "--token",
                "t"
            ])
            .is_ok()
        );
        assert!(parse(&["--server", "http://192.0.2.1:9", "clear", hash, "0"]).is_err());
        assert!(parse(&["--token", "t", "clear", hash, "0"]).is_err());
        assert!(parse(&["--json", "clear", hash, "0"]).is_err());
        assert!(parse(&["--limit", "5", "--json", "--server", "http://192.0.2.1:9"]).is_ok());
    }

    /// `info` and `stream` honour the egress settings as `serve` does: with
    /// the `proxy` feature the engine gets the egress, without it the command
    /// refuses to run.
    #[test]
    fn one_shot_commands_take_the_egress() {
        use clap::Parser;
        let parse = |cmd: &str| {
            let cli = Cli::try_parse_from(["seedpipe", cmd, "x", "--proxy", "socks5://127.0.0.1"])
                .unwrap();
            match cli.cmd {
                super::Cmd::Info { common, .. } | super::Cmd::Stream { common, .. } => {
                    super::config(&common)
                }
                _ => unreachable!(),
            }
        };
        for cmd in ["info", "stream"] {
            let cfg = parse(cmd);
            #[cfg(feature = "proxy")]
            assert_eq!(
                cfg.unwrap().egress.map(|e| e.to_string()).as_deref(),
                Some("SOCKS5 proxy 127.0.0.1:1080")
            );
            #[cfg(not(feature = "proxy"))]
            assert!(cfg.is_err());
        }
    }

    #[test]
    fn buffer_asks() {
        use super::{buffers, parse_buffer};
        assert_eq!(parse_buffer("auto"), Ok(BufferAsk::Auto));
        assert_eq!(parse_buffer(" Auto "), Ok(BufferAsk::Auto));
        assert_eq!(parse_buffer("12.5"), Ok(BufferAsk::Secs(12.5)));
        assert!(parse_buffer("-1").is_err());
        assert!(parse_buffer("inf").is_err());
        assert!(parse_buffer("autox").is_err());
        assert!(buffers(BufferAsk::Auto));
        assert!(buffers(BufferAsk::Secs(5.0)));
        assert!(!buffers(BufferAsk::Secs(0.0)));
    }

    /// play and stream default to Auto; playback stays off unless asked.
    #[test]
    fn prebuffer_defaults() {
        let ask = |args: &[&str]| match Cli::try_parse_from(args).unwrap().cmd {
            Cmd::Playback { prebuffer, .. }
            | Cmd::Play { prebuffer, .. }
            | Cmd::Stream { prebuffer, .. } => prebuffer,
            _ => unreachable!(),
        };
        assert_eq!(ask(&["seedpipe", "play", "x"]), BufferAsk::Auto);
        assert_eq!(ask(&["seedpipe", "stream", "x"]), BufferAsk::Auto);
        assert_eq!(
            ask(&["seedpipe", "playback", "x", "--file", "0"]),
            BufferAsk::Secs(0.0)
        );
        assert_eq!(
            ask(&[
                "seedpipe",
                "playback",
                "x",
                "--file",
                "0",
                "--prebuffer",
                "auto"
            ]),
            BufferAsk::Auto
        );
    }

    #[test]
    fn sizes() {
        assert_eq!(parse_size("64MiB"), Ok(64 << 20));
        assert_eq!(super::parse_burst("off"), Ok(0));
        assert_eq!(super::parse_burst(" OFF "), Ok(0));
        assert_eq!(super::parse_burst("256MiB"), Ok(256 << 20));
        assert!(super::parse_burst("of").is_err());
        assert_eq!(parse_size("512MB"), Ok(512_000_000));
        assert_eq!(parse_size("1GiB"), Ok(1 << 30));
        assert_eq!(parse_size("4096"), Ok(4096));
        assert!(parse_size("12XB").is_err());
        assert!(parse_size("MiB").is_err());
    }
}

#[cfg(test)]
mod pick_tests {
    use super::*;

    fn meta(files: &[(&str, u64)]) -> Meta {
        // A tiny multi-file info dict (piece hashes are not checked here).
        let piece = 16384u64;
        let total: u64 = files.iter().map(|f| f.1).sum();
        let pieces = total.div_ceil(piece) as usize;
        let mut info = b"d5:filesl".to_vec();
        for (name, len) in files {
            info.extend_from_slice(
                format!("d6:lengthi{len}e4:pathl{}:{name}ee", name.len()).as_bytes(),
            );
        }
        info.extend_from_slice(b"e4:name1:x12:piece lengthi16384e6:pieces");
        info.extend_from_slice(format!("{}:", pieces * 20).as_bytes());
        info.extend(std::iter::repeat_n(0u8, pieces * 20));
        info.push(b'e');
        let mut h = <librqbit_sha1_wrapper::Sha1 as librqbit_sha1_wrapper::ISha1>::new();
        librqbit_sha1_wrapper::ISha1::update(&mut h, &info);
        let ih = seedpipe_engine::Id20::new(librqbit_sha1_wrapper::ISha1::finish(h));
        Meta::from_info(ih, &info, vec![]).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn file_by_index_or_name() {
        let m = meta(&[
            ("S01E01.mkv", 900),
            ("S01E02.mkv", 1000),
            ("S01E10.mkv", 950),
            ("x.nfo", 10),
        ]);
        let media = seedpipe_httpd::media_files(&m);
        assert_eq!(match_file(&m, &media, "2"), Ok(FileIdx(2)));
        assert_eq!(match_file(&m, &media, "e02"), Ok(FileIdx(1)));
        assert_eq!(
            match_file(&m, &media, "nfo"),
            Ok(FileIdx(3)),
            "non-media by name"
        );
        assert!(match_file(&m, &media, "S01").is_err_and(|e| e.contains("several")));
        assert!(match_file(&m, &media, "S09").is_err());
    }

    #[test]
    fn default_is_first_episode_or_the_movie() {
        let series = meta(&[("E02.mkv", 1000), ("E01.mkv", 900), ("E03.mkv", 950)]);
        let media = seedpipe_httpd::media_files(&series);
        assert_eq!(media[default_pick(&series, &media)].1, "E01.mkv");
        let movie = meta(&[("sample.mkv", 50), ("Movie.mkv", 5000)]);
        let media = seedpipe_httpd::media_files(&movie);
        assert_eq!(media[default_pick(&movie, &media)].1, "Movie.mkv");
        let extras = meta(&[
            ("Bonus trailer.mkv", 50),
            ("S01E01.mkv", 1000),
            ("S01E02.mkv", 900),
        ]);
        let media = seedpipe_httpd::media_files(&extras);
        assert_eq!(media[default_pick(&extras, &media)].1, "S01E01.mkv");
    }
}

#[cfg(test)]
mod exec_tests {
    use super::*;

    fn words(cmd: &str, posix: bool) -> Vec<String> {
        split_words(cmd, posix).unwrap_or_else(|e| panic!("{cmd}: {e}"))
    }

    #[test]
    fn quoted_paths_keep_their_spaces() {
        for posix in [true, false] {
            assert_eq!(words("mpv  --fs {url}", posix), ["mpv", "--fs", "{url}"]);
            assert_eq!(
                words(r#""/opt/My Player/play" --title "a b" {url}"#, posix),
                ["/opt/My Player/play", "--title", "a b", "{url}"]
            );
            assert_eq!(
                words(r#"play "" x"#, posix),
                ["play", "", "x"],
                "empty word"
            );
            assert_eq!(words(r#"pre"fix suf"fix"#, posix), ["prefix suffix"]);
            assert!(split_words(r#""/opt/My Player"#, posix).is_err());
            assert!(words(" \t ", posix).is_empty());
        }
    }

    #[test]
    fn posix_quoting_and_escapes() {
        assert_eq!(
            words(r"'/opt/it'\''s/play' {url}", true),
            ["/opt/it's/play", "{url}"]
        );
        assert_eq!(
            words(r"/opt/My\ Player/play", true),
            ["/opt/My Player/play"]
        );
        assert_eq!(words(r#""say \"hi\" \n""#, true), [r#"say "hi" \n"#]);
        assert_eq!(words(r"trailing\", true), [r"trailing\"]);
        assert!(split_words("'open", true).is_err());
    }

    #[test]
    fn windows_backslashes_are_path_characters() {
        assert_eq!(
            words(r#""C:\Program Files\VideoLAN\VLC\vlc.exe" {url}"#, false),
            [r"C:\Program Files\VideoLAN\VLC\vlc.exe", "{url}"]
        );
        assert_eq!(
            words(r"C:\mpv\mpv.exe \\nas\share", false),
            [r"C:\mpv\mpv.exe", r"\\nas\share"]
        );
        assert_eq!(words("it's", false), ["it's"], "single quotes are ordinary");
    }

    #[test]
    fn url_is_substituted_or_appended() {
        let url = "http://127.0.0.1:7373/stream/x";
        assert_eq!(
            exec_argv(r#""/opt/My Player/play" --url={url}"#, url, true),
            Ok(vec![
                "/opt/My Player/play".to_owned(),
                format!("--url={url}")
            ])
        );
        assert_eq!(
            exec_argv("open -a VLC", url, true),
            Ok(vec![
                "open".to_owned(),
                "-a".to_owned(),
                "VLC".to_owned(),
                url.to_owned()
            ])
        );
        assert!(exec_argv("  ", url, true).is_err());
        assert!(exec_argv("\"\"", url, true).is_ok_and(|argv| argv == ["", url]));
    }

    #[cfg(unix)]
    #[test]
    fn launchers_exit_at_once_and_successfully() {
        use std::os::unix::process::ExitStatusExt;
        let ok = Ok(std::process::ExitStatus::from_raw(0));
        let failed = Ok(std::process::ExitStatus::from_raw(1 << 8));
        assert!(launched(&ok, Duration::from_millis(300)));
        assert!(
            !launched(&ok, LAUNCHER_EXIT),
            "a player that ran, then quit"
        );
        assert!(
            !launched(&failed, Duration::from_millis(300)),
            "a failed launch ends the stream"
        );
        assert!(!launched(
            &Err(std::io::ErrorKind::Other.into()),
            Duration::ZERO
        ));
    }
}

#[cfg(test)]
mod warm_tests {
    use super::*;

    #[test]
    fn hint_only_without_progress() {
        assert_eq!(
            stuck_hint(0, 0, 100).as_deref(),
            Some("still buffering: no data yet")
        );
        assert_eq!(
            stuck_hint(40, 40, 100).as_deref(),
            Some("still buffering: no progress (40%)")
        );
        assert_eq!(stuck_hint(0, 1, 100), None);
    }

    /// A ready session keeps being refreshed (not just once) until it is gone.
    #[tokio::test]
    async fn refreshes_until_the_session_ends() {
        let mut calls = 0;
        let started = std::time::Instant::now();
        refresh_until_gone(Duration::from_millis(5), || {
            calls += 1;
            calls < 4
        })
        .await;
        assert_eq!(calls, 4);
        assert!(
            started.elapsed() >= Duration::from_millis(20),
            "paced by the period"
        );
    }
}

#[cfg(test)]
mod listen_tests {
    use super::*;

    fn loopback(port: u16) -> SocketAddr {
        SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), port)
    }

    /// A daemon on the wildcard address (`serve --listen 0.0.0.0:7373`) takes
    /// the default port too, although macOS would let a loopback bind shadow it.
    #[tokio::test]
    async fn default_moves_off_a_wildcard_holder() {
        let held = std::net::TcpListener::bind(("0.0.0.0", 0)).expect("bind a port");
        let port = held.local_addr().expect("address").port();
        let (listener, moved) = stream_listener(None, loopback(port))
            .await
            .expect("a free port");
        assert!(moved);
        assert_ne!(listener.local_addr().expect("address").port(), port);
    }

    #[tokio::test]
    async fn default_moves_off_a_loopback_holder() {
        let held = std::net::TcpListener::bind(loopback(0)).expect("bind a port");
        let port = held.local_addr().expect("address").port();
        let (_, moved) = stream_listener(None, loopback(port))
            .await
            .expect("a free port");
        assert!(moved);
        let given = stream_listener(Some(loopback(port)), loopback(port)).await;
        assert!(given.is_err(), "an address given explicitly must be free");
    }

    #[tokio::test]
    async fn free_default_is_used() {
        let port = std::net::TcpListener::bind(("0.0.0.0", 0))
            .and_then(|l| l.local_addr())
            .expect("a free port")
            .port();
        let (listener, moved) = stream_listener(None, loopback(port)).await.expect("free");
        assert!(!moved);
        assert_eq!(listener.local_addr().expect("address"), loopback(port));
    }
}
