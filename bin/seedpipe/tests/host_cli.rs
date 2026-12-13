//! Desktop host behaviour of the CLI: stop signals, the open-file limit, the
//! `stream` listener and `--exec` launchers.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod isolated;

#[path = "../../../crates/engine/tests/support/mod.rs"]
mod support;

use std::{
    io::{BufRead, BufReader},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

use support::Fixture;

const BIN: &str = env!("CARGO_BIN_EXE_seedpipe");

fn temp_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("seedpipe-host-{}-{name}", std::process::id()))
}

/// A .torrent file nobody seeds: `stream` serves it, and nothing ever arrives.
fn torrent_file(name: &str) -> PathBuf {
    let fx = Fixture::new(256 * 1024, &[1024 * 1024 + 3], 61);
    let mut t = b"d4:info".to_vec();
    t.extend_from_slice(&fx.meta_info);
    t.push(b'e');
    let path = temp_path(name);
    std::fs::write(&path, t).unwrap();
    path
}

/// `stream` on a torrent without peers, its first stdout line, and its stderr
/// lines as they come.
fn stream(torrent: &PathBuf, args: &[&str]) -> (Child, String, mpsc::Receiver<String>) {
    let mut child = Command::new(BIN)
        .envs(isolated::env())
        .arg("stream")
        .arg(torrent)
        .args(["--no-dht", "--no-upnp", "--file", "0", "--prebuffer", "0"])
        .args(args)
        .env_remove("SEEDPIPE_TOKEN")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut url = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut url)
        .unwrap();
    let (tx, rx) = mpsc::channel();
    let err = child.stderr.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(err).lines().map_while(Result::ok) {
            let _ = tx.send(line);
        }
    });
    (child, url, rx)
}

/// Stderr lines until one contains `want`, or `None` after 30 s.
fn wait_for(lines: &mpsc::Receiver<String>, want: &str) -> Option<String> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let line = lines.recv_timeout(left).ok()?;
        if line.contains(want) {
            return Some(line);
        }
    }
}

fn stop(mut child: Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// A copy of this seedpipe under a directory whose name has spaces, for an
/// `--exec` command that must quote it.
fn binary_with_spaces() -> PathBuf {
    let dir = temp_path("dir with spaces");
    std::fs::create_dir_all(&dir).unwrap();
    let copy = dir.join(format!("seed pipe{}", std::env::consts::EXE_SUFFIX));
    let _ = std::fs::remove_file(&copy);
    if std::fs::hard_link(BIN, &copy).is_err() {
        std::fs::copy(BIN, &copy).unwrap();
    }
    copy
}

/// A launcher (`open -a VLC`, `xdg-open`) hands the URL over and exits at once
/// with success; the stream keeps serving for the player it started.
#[test]
fn stream_outlives_an_exec_launcher() {
    let torrent = torrent_file("launcher.torrent");
    let launcher = binary_with_spaces();
    // `--version` exits 0 whatever follows it (the appended URL).
    let exec = format!("\"{}\" --version", launcher.display());
    let (mut child, url, lines) = stream(&torrent, &["--listen", "127.0.0.1:0", "--exec", &exec]);
    assert!(url.starts_with("http://127.0.0.1:"), "stdout: {url}");
    let notice = wait_for(&lines, "exited at once");
    assert!(
        notice.is_some_and(|l| l.contains("serving until Ctrl-C")),
        "no launcher notice; exit: {:?}",
        child.try_wait()
    );
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        matches!(child.try_wait(), Ok(None)),
        "the stream stopped with the launcher"
    );
    stop(child);
    let _ = std::fs::remove_file(&torrent);
    let _ = std::fs::remove_file(&launcher);
}

/// A quick `--exec` command that reads the stream itself (a probe, a player
/// quit at once) is not a launcher: when it exits, the session ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stream_ends_after_an_exec_command_that_read_it() {
    if Command::new("curl").arg("--version").output().is_err() {
        eprintln!("skipped: no curl");
        return;
    }
    let fx = Fixture::new(256 * 1024, &[300 * 1024 + 5], 62);
    let peer = support::seeder(&fx, support::Faults::default()).await;
    let mut t = b"d4:info".to_vec();
    t.extend_from_slice(&fx.meta_info);
    t.push(b'e');
    let torrent = temp_path("probe.torrent");
    std::fs::write(&torrent, t).unwrap();
    let body = temp_path("probe.body");
    let exec = format!("curl -sS --fail -o \"{}\" {{url}}", body.display());
    let peer = peer.to_string();
    let (mut child, url, _lines) = stream(
        &torrent,
        &["--listen", "127.0.0.1:0", "--peer", &peer, "--exec", &exec],
    );
    assert!(url.starts_with("http://127.0.0.1:"), "stdout: {url}");
    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if Instant::now() >= deadline {
            break None;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    stop(child);
    let fetched = std::fs::read(&body).unwrap_or_default();
    let _ = std::fs::remove_file(&torrent);
    let _ = std::fs::remove_file(&body);
    assert_eq!(fetched.len(), 300 * 1024 + 5, "curl read the whole file");
    assert!(
        status.is_some_and(|s| s.success()),
        "the session outlived the command: {status:?}"
    );
}

/// `stream` without `--listen` moves to a free port when 127.0.0.1:7373 is
/// taken (a running `serve` holds it by default); an address given explicitly
/// must be free, and that fails before the engine starts.
#[test]
fn stream_moves_off_a_taken_default_port() {
    // Held here, or already held by something else: taken either way.
    let _held = std::net::TcpListener::bind("127.0.0.1:7373");
    let torrent = torrent_file("taken.torrent");
    let (child, url, lines) = stream(&torrent, &[]);
    assert!(url.starts_with("http://127.0.0.1:"), "stdout: {url}");
    assert!(!url.starts_with("http://127.0.0.1:7373/"), "stdout: {url}");
    let moved = wait_for(&lines, "is taken; serving on");
    assert!(moved.is_some_and(|l| l.starts_with("127.0.0.1:7373 is taken")));
    stop(child);

    let out = Command::new(BIN)
        .envs(isolated::env())
        .arg("stream")
        .arg(&torrent)
        .args(["--listen", "127.0.0.1:7373", "--no-dht", "--no-upnp"])
        .env_remove("SEEDPIPE_TOKEN")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(
        out.stdout.is_empty(),
        "stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(
        stderr.contains("cannot listen on 127.0.0.1:7373"),
        "stderr: {stderr}"
    );
    assert!(!stderr.contains("resolving metadata"), "stderr: {stderr}");
    let _ = std::fs::remove_file(&torrent);
}

/// A malformed `--exec` command fails before anything starts.
#[test]
fn stream_rejects_an_unterminated_exec_quote() {
    let out = Command::new(BIN)
        .envs(isolated::env())
        .args(["stream", "0123456789abcdef0123456789abcdef01234567"])
        .args(["--listen", "127.0.0.1:0", "--no-dht", "--no-upnp"])
        .args(["--exec", "\"/opt/My Player/play {url}"])
        .env_remove("SEEDPIPE_TOKEN")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(
        stderr.contains("unterminated quote in --exec command"),
        "stderr: {stderr}"
    );
    assert!(out.stdout.is_empty());
}

/// Value of an unlabelled sample in Prometheus text, if present.
fn sample(metrics: &str, name: &str) -> Option<f64> {
    metrics
        .lines()
        .find_map(|l| l.strip_prefix(name)?.strip_prefix(' '))
        .and_then(|v| v.parse().ok())
}

/// The daemon's `/metrics` carries the process and host gauges on every desktop
/// OS, not only where /proc exists (PARITY-7).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serve_metrics_report_process_gauges() {
    let mut child = Command::new(BIN)
        .args(["serve", "--no-state", "--listen", "127.0.0.1:0"])
        .args(["--no-dht", "--no-upnp"])
        .env_remove("SEEDPIPE_CONFIG")
        .env_remove("SEEDPIPE_TOKEN")
        .env_remove("SEEDPIPE_LAN_CONTROL")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let base = line.trim().to_owned();
    let client = seedpipe_engine::http_client()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();
    // Read the whole body before stopping the daemon: `send` returns at the
    // headers, and on Windows a stopped server resets the unread rest.
    let metrics = match client.get(format!("{base}/metrics")).send().await {
        Ok(response) => response.text().await,
        Err(e) => Err(e),
    };
    stop(child);
    let metrics = metrics.unwrap();

    let mut always = vec![
        "process_start_time_seconds",
        "process_open_fds",
        "process_resident_memory_bytes",
        "process_cpu_seconds_total",
        "seedpipe_process_resident_memory_peak_bytes",
        "seedpipe_host_memory_total_bytes",
    ];
    if cfg!(any(target_os = "linux", target_os = "macos")) {
        always.extend(["process_virtual_memory_bytes", "seedpipe_process_threads"]);
    }
    if cfg!(unix) {
        always.push("process_max_fds");
    }
    if cfg!(any(target_os = "linux", windows)) {
        always.push("seedpipe_host_memory_available_bytes");
    }
    for name in always {
        assert!(
            sample(&metrics, name).is_some(),
            "{name} missing from /metrics on {}:\n{metrics}",
            std::env::consts::OS
        );
    }
    assert_eq!(
        sample(&metrics, "seedpipe_host_cache_limit_bytes"),
        None,
        "the daemon applies no host cache limit, so it reports none"
    );
    let rss = sample(&metrics, "process_resident_memory_bytes").unwrap();
    let peak = sample(&metrics, "seedpipe_process_resident_memory_peak_bytes").unwrap();
    let total = sample(&metrics, "seedpipe_host_memory_total_bytes").unwrap();
    assert!(
        0.0 < rss && rss <= peak && peak < total,
        "{rss} {peak} {total}"
    );
}

#[cfg(unix)]
mod unix {
    use super::*;

    /// `serve --no-state` started through `sh -c SCRIPT`, where `$0` is seedpipe,
    /// and its address line.
    fn serve_via(script: &str) -> (Child, String) {
        let mut child = Command::new("sh")
            .envs(isolated::env())
            .args(["-c", script, BIN])
            .env_remove("SEEDPIPE_CONFIG")
            .env_remove("SEEDPIPE_TOKEN")
            .env_remove("SEEDPIPE_LAN_CONTROL")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert!(
            line.starts_with("http://"),
            "unexpected first line {line:?}"
        );
        (child, line)
    }

    const SERVE: &str = "exec \"$0\" serve --listen 127.0.0.1:0 --no-state --no-dht --no-upnp";

    fn signal(child: &Child, signal: rustix::process::Signal) {
        rustix::process::kill_process(rustix::process::Pid::from_child(child), signal).unwrap();
    }

    /// A closed terminal (SIGHUP) stops the daemon as cleanly as SIGTERM.
    #[test]
    fn sighup_stops_serve_cleanly() {
        let (mut child, _) = serve_via(SERVE);
        signal(&child, rustix::process::Signal::HUP);
        let status = child.wait().unwrap();
        assert!(status.success(), "clean shutdown: {status:?}");
    }

    /// Under `nohup` (SIGHUP ignored) the daemon outlives the terminal.
    #[test]
    fn serve_under_nohup_ignores_sighup() {
        let (mut child, _) = serve_via(&format!("trap '' HUP; {SERVE}"));
        signal(&child, rustix::process::Signal::HUP);
        std::thread::sleep(Duration::from_millis(500));
        assert!(matches!(child.try_wait(), Ok(None)), "SIGHUP stopped it");
        signal(&child, rustix::process::Signal::TERM);
        let status = child.wait().unwrap();
        assert!(status.success(), "clean shutdown: {status:?}");
    }

    /// seedpipe raises a low soft open-file limit toward the hard limit at start.
    #[test]
    fn startup_raises_the_soft_fd_limit() {
        let out = Command::new("sh")
            .envs(isolated::env())
            .args([
                "-c",
                "ulimit -Sn 256 && ulimit -Hn && exec \"$0\" doctor",
                BIN,
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{out:?}");
        let mut lines = stdout.lines();
        let hard = lines.next().unwrap().trim();
        // "  ok    open files       limit 10240 allows the peer target of 80"
        let soft: u64 = stdout
            .lines()
            .find(|l| l.contains("open files"))
            .and_then(|l| l.split_once("limit "))
            .and_then(|(_, rest)| rest.split_whitespace().next())
            .expect("doctor reports the limit")
            .parse()
            .unwrap();
        let want = hard.parse::<u64>().map_or(10_240, |hard| hard.min(10_240));
        assert_eq!(soft, want.max(256), "hard limit {hard}");
    }
}

/// `serve --web-hls` with a worker whose `--check` runs `check` (shell).
#[cfg(all(unix, feature = "web-ui"))]
fn serve_with_worker(name: &str, check: &str) -> (Child, mpsc::Receiver<String>) {
    use std::os::unix::fs::PermissionsExt;
    let worker = temp_path(name);
    std::fs::write(&worker, format!("#!/bin/sh\n{check}\n")).unwrap();
    std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut child = Command::new(BIN)
        .envs(isolated::env())
        .args(["serve", "--listen", "127.0.0.1:0", "--no-state"])
        .args(["--no-dht", "--no-upnp", "--no-update-check", "--web-ui"])
        .arg(format!("--web-hls={}", worker.display()))
        .env_remove("SEEDPIPE_CONFIG")
        .env_remove("SEEDPIPE_TOKEN")
        .env_remove("SEEDPIPE_LAN_CONTROL")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (tx, rx) = mpsc::channel();
    let err = child.stderr.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(err).lines().map_while(Result::ok) {
            let _ = tx.send(line);
        }
    });
    (child, rx)
}

/// GStreamer's first plugin scan can take minutes: `serve` says what it waits
/// for, and a stop asked for meanwhile ends it at once, with success.
#[cfg(all(unix, feature = "web-ui"))]
#[test]
fn a_slow_hls_worker_check_is_announced_and_can_be_stopped() {
    let (mut child, lines) = serve_with_worker("slow-hls-worker", "exec sleep 60");
    let notice = wait_for(&lines, "scan its plugins");
    assert!(notice.is_some(), "no notice; exit: {:?}", child.try_wait());
    let asked = Instant::now();
    let pid = child.id().to_string();
    assert!(
        Command::new("kill")
            .args(["-TERM", &pid])
            .status()
            .unwrap()
            .success()
    );
    let status = child.wait().unwrap();
    assert!(status.success(), "{status}");
    assert!(asked.elapsed() < Duration::from_secs(10));
    let _ = std::fs::remove_file(temp_path("slow-hls-worker"));
}

/// A worker that fails its check still stops the start, with its reason.
#[cfg(all(unix, feature = "web-ui"))]
#[test]
fn a_failing_hls_worker_check_stops_the_start() {
    let (mut child, lines) = serve_with_worker("broken-hls-worker", "exit 1");
    assert!(wait_for(&lines, "plugins are unavailable").is_some());
    assert!(!child.wait().unwrap().success());
    let _ = std::fs::remove_file(temp_path("broken-hls-worker"));
}
