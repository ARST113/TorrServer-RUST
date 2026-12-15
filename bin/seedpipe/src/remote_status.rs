use std::{
    fmt::Write as _,
    io::{self, IsTerminal as _, Write as _},
    time::{Duration, SystemTime},
};

use seedpipe_engine::Id20;
use serde_json::Value;

use crate::{
    daemon::{Failure, Remote, response_error},
    units::{rate, size},
};

const REFRESH: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(30);

pub(crate) async fn run(
    remote: &Remote,
    hash: Option<Id20>,
    watch: bool,
    json: bool,
) -> Result<(), Failure> {
    let path = match hash {
        Some(hash) => format!("/api/v1/torrents/{}/status", hash.as_string()),
        None => "/api/v1/status".to_owned(),
    };
    let client = Remote::client()?;
    // On a terminal each refresh replaces the last instead of scrolling.
    let redraw = watch && !json && io::stdout().is_terminal() && crate::status::ansi();
    let poll = async {
        let mut delay = Duration::ZERO;
        let mut backoff = REFRESH;
        // Lines of the last snapshot on screen (0 after a notice below it).
        let mut drawn = 0;
        loop {
            tokio::time::sleep(delay).await;
            let request = remote
                .request_with_client(&client, reqwest::Method::GET, &path)?
                .timeout(Duration::from_secs(5));
            let response = async move {
                let response = request.send().await?;
                let status = response.status();
                let retry = response
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .and_then(retry_after);
                Ok::<_, reqwest::Error>((status, retry, response.text().await?))
            }
            .await;
            let (status, retry, body) = match response {
                Ok(response) => response,
                Err(error)
                    if watch
                        && (error.is_timeout()
                            || error.is_connect()
                            || error.is_request()
                            || error.is_body()) =>
                {
                    delay = backoff;
                    backoff = (backoff * 2).min(MAX_BACKOFF);
                    eprintln!("{error}; retrying in {} s", delay.as_secs());
                    drawn = 0;
                    continue;
                }
                Err(error) => return Err(remote.transport_failure(&error)),
            };
            if watch
                && matches!(
                    status,
                    reqwest::StatusCode::SERVICE_UNAVAILABLE
                        | reqwest::StatusCode::TOO_MANY_REQUESTS
                        | reqwest::StatusCode::BAD_GATEWAY
                        | reqwest::StatusCode::GATEWAY_TIMEOUT
                )
            {
                delay = retry.unwrap_or(backoff);
                backoff = (backoff * 2).min(MAX_BACKOFF);
                eprintln!(
                    "{}; retrying in {} s",
                    response_error(status, &body),
                    delay.as_secs()
                );
                drawn = 0;
                continue;
            }
            if !status.is_success() {
                return Err(Failure::response(status, &body));
            }
            delay = REFRESH;
            backoff = REFRESH;
            let snapshot: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
            let output = if json {
                format!("{snapshot}\n")
            } else if hash.is_some() {
                torrent_text(&snapshot)?
            } else {
                daemon_text(&snapshot)
            };
            let output = if redraw {
                let (width, height) = terminal_size::terminal_size_of(io::stdout())
                    .map_or((120, None), |(w, h)| (w.0 as usize, Some(h.0 as usize)));
                let (text, lines) = in_place(drawn, &output, width.max(20), height);
                drawn = lines;
                text
            } else {
                output
            };
            let mut out = io::stdout().lock();
            match out.write_all(output.as_bytes()).and_then(|()| out.flush()) {
                Ok(()) if watch => {}
                Ok(()) => return Ok(()),
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
                Err(error) => return Err(error.to_string().into()),
            }
        }
    };
    if watch {
        tokio::select! {
            result = poll => result,
            result = tokio::signal::ctrl_c() => result.map_err(|e| e.to_string().into()),
        }
    } else {
        poll.await
    }
}

/// `text` drawn over the `drawn` lines printed last: the cursor goes back to
/// their first line and clears to the end of the screen first. Lines are cut
/// to `width` so none wraps, and to fewer than `height` rows (the cursor
/// cannot go back above the screen) with a last line saying how many were
/// left out, so the count stays right. Returns the output and how many lines
/// it covers.
fn in_place(drawn: usize, text: &str, width: usize, height: Option<usize>) -> (String, usize) {
    let mut out = if drawn > 0 {
        format!("\r\x1b[{drawn}A\x1b[J")
    } else {
        String::new()
    };
    let all: Vec<&str> = text.lines().collect();
    let room = height.map_or(usize::MAX, |h| h.saturating_sub(1).max(2));
    let shown = if all.len() > room {
        room - 1
    } else {
        all.len()
    };
    for line in &all[..shown] {
        out.push_str(&crate::status::fit(line, width));
        out.push('\n');
    }
    let mut lines = shown;
    if shown < all.len() {
        let more = format!(
            "... {} more lines; make the window taller",
            all.len() - shown
        );
        out.push_str(&crate::status::fit(&more, width));
        out.push('\n');
        lines += 1;
    }
    (out, lines)
}

fn retry_after(value: &str) -> Option<Duration> {
    let value = value.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        // The protocol permits zero; avoid retrying a saturated server in a tight loop.
        // Clamp only values beyond what an Instant can reliably represent.
        return Some(Duration::from_secs(seconds.clamp(1, 31_536_000)));
    }
    let retry_at = httpdate::parse_http_date(value).ok()?;
    Some(
        retry_at
            .duration_since(SystemTime::now())
            .unwrap_or_default()
            .max(REFRESH),
    )
}

fn bytes(value: &Value) -> String {
    value.as_u64().map_or_else(|| "—".into(), size)
}

/// A count, or `—` when the daemon does not report it.
fn count(value: &Value) -> String {
    value.as_u64().map_or_else(|| "—".into(), |n| n.to_string())
}

/// A stream's health, rates and buffered seconds: `  too slow  needs 2.5 MiB/s
/// buffer 3.2 s` (each part only when known and worth showing).
fn stream_health(stream: &Value) -> String {
    let mut out = String::new();
    match stream["health"].as_str() {
        Some("too_slow") => out.push_str("  too slow"),
        Some("marginal") => out.push_str("  marginal"),
        Some("ok") => out.push_str("  ok"),
        _ => {}
    }
    if let Some(needed) = stream["needed_bytes_per_sec"].as_u64() {
        let _ = write!(out, "  needs {}", rate(needed));
    }
    if let Some(secs) = stream["buffer_seconds"].as_f64() {
        let _ = write!(out, "  buffer {secs:.1} s");
    }
    out
}

fn daemon_text(s: &Value) -> String {
    let cache = &s["cache"];
    let streams = &s["streams"];
    let limits = &s["limits"];
    let mut out = format!(
        "Seedpipe ({})  uptime {} s  {} torrents\n  cache {} charged / {} budget ({} live)\n  streams {} active, {} paused, {} waiting, {} stalled, {} slow, {} prebuffering ({} warnings total)\n  limits {} peers/torrent, {} dials/torrent, {} HTTP connections\n",
        s["profile"].as_str().unwrap_or("embedded"),
        s["uptime_ms"].as_u64().unwrap_or_default() / 1000,
        s["torrents"],
        bytes(&cache["charged_bytes"]),
        bytes(&cache["budget_bytes"]),
        bytes(&cache["live_bytes"]),
        streams["active"],
        streams["paused"],
        streams["waiting"],
        streams["stalled"],
        count(&streams["slow"]),
        count(&streams["prebuffers"]),
        streams["stall_warnings_total"],
        limits["peers_per_torrent"],
        limits["dials_per_torrent"],
        limits["http_connections"],
    );
    // The cache burst, while it holds the cap above the configured cache.
    let burst = &cache["burst"];
    if let Some(state @ ("active" | "shrinking")) = burst["state"].as_str() {
        let _ = writeln!(
            out,
            "  cache burst {state}: target {} of at most {}",
            bytes(&burst["target_bytes"]),
            bytes(&burst["limit_bytes"]),
        );
    }
    // A newer release, when the daemon's update check found one.
    let update = &s["update"];
    if update["available"].as_bool() == Some(true)
        && let (Some(version), Some(url)) = (update["latest"].as_str(), update["url"].as_str())
    {
        let _ = writeln!(out, "  update seedpipe {version} is available: {url}");
    }
    out
}

fn torrent_text(s: &Value) -> Result<String, String> {
    let peers = &s["peers"];
    // A daemon from before these fields leaves them out.
    let count = |key: &str| {
        peers[key]
            .as_u64()
            .map_or("?".to_owned(), |n| n.to_string())
    };
    let cache = &s["cache"];
    let transfer = &s["transfer"];
    let requests = &s["requests"];
    let mut out = format!(
        "{:?} ({})  {}\n  peers {}/{} connected, {} seeders, {} unchoked, {} dialing, {} known\n  down {}/s  up {}/s  requests {}/{} on wire\n  cache {} reserved, {}/{} pieces verified, {} partial, {} hash failures\n",
        s["name"].as_str().unwrap_or_default(),
        s["info_hash"].as_str().unwrap_or_default(),
        s["state"].as_str().unwrap_or_default(),
        peers["connected"],
        peers["target"],
        count("seeders"),
        peers["unchoked"],
        peers["dials_in_flight"],
        count("known"),
        bytes(&transfer["download_bytes_per_sec"]),
        bytes(&transfer["upload_bytes_per_sec"]),
        requests["on_wire"],
        requests["target_depth"],
        bytes(&cache["reserved_bytes"]),
        cache["pieces_verified_resident"],
        cache["pieces_total"],
        cache["pieces_partial"],
        cache["hash_failures"],
    );
    let dials: Vec<String> = s["dial_results"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, n)| n.as_u64() != Some(0))
        .map(|(result, n)| format!("{result} {n}"))
        .collect();
    if !dials.is_empty() {
        let _ = writeln!(out, "  dials so far: {}", dials.join(", "));
    }
    // Connected of tried, by where the address came from.
    let sources: Vec<String> = s["dial_sources"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(source, outcomes)| {
            let counts = outcomes.as_object().into_iter().flatten();
            let tried: u64 = counts.filter_map(|(_, n)| n.as_u64()).sum();
            let ok = outcomes["ok"].as_u64().unwrap_or(0);
            format!("{source} {ok}/{tried}")
        })
        .collect();
    if !sources.is_empty() {
        let _ = writeln!(out, "  connected by source: {}", sources.join(", "));
    }
    let streams = s["streams"]
        .as_array()
        .ok_or("invalid torrent status: missing streams")?;
    for stream in streams {
        let file = stream["file_path"]
            .as_array()
            .map(|parts| {
                parts
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("/")
            })
            .unwrap_or_default();
        let state = if stream["prebuffer"].as_bool() == Some(true) {
            "prebuffer".to_owned()
        } else if stream["paused"].as_bool() == Some(true) {
            "paused".to_owned()
        } else if let Some(wait) = stream["waiting_ms"].as_u64() {
            format!("waiting {wait} ms")
        } else {
            "open".to_owned()
        };
        let lower_bound = if stream["buffer_scan_limited"].as_bool() == Some(true) {
            "≥"
        } else {
            ""
        };
        writeln!(
            out,
            "  stream #{} {file:?}  read at {}  ready {lower_bound}{}  target {}  {state}{}",
            stream["id"],
            bytes(&stream["read_offset_bytes"]),
            bytes(&stream["buffer_ready_bytes"]),
            bytes(&stream["target_window_bytes"]),
            stream_health(stream),
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn stream_health_text() {
        assert_eq!(stream_health(&json!({})), "");
        assert_eq!(
            stream_health(
                &json!({"health": "unknown", "needed_bytes_per_sec": null, "buffer_seconds": null})
            ),
            ""
        );
        assert_eq!(
            stream_health(
                &json!({"health": "too_slow", "needed_bytes_per_sec": 2_621_440, "buffer_seconds": 3.25})
            ),
            "  too slow  needs 2.5 MiB/s  buffer 3.2 s"
        );
        assert_eq!(stream_health(&json!({"health": "marginal"})), "  marginal");
    }

    #[test]
    fn watch_redraws_over_the_last_snapshot() {
        let (first, n) = in_place(0, "a\nb\n", 80, None);
        assert_eq!((first.as_str(), n), ("a\nb\n", 2), "nothing to replace yet");
        let (next, n) = in_place(2, "c\nd\ne\n", 80, Some(24));
        assert_eq!((next.as_str(), n), ("\r\x1b[2A\x1b[Jc\nd\ne\n", 3));
        let (cut, _) = in_place(0, &"x".repeat(50), 20, None);
        assert!(
            cut.starts_with(&"x".repeat(19)) && !cut.contains(&"x".repeat(20)),
            "never wraps: {cut:?}"
        );
    }

    #[test]
    fn watch_keeps_a_tall_snapshot_on_the_screen() {
        let text: String = (0..30).map(|i| format!("stream {i}\n")).collect();
        let (out, n) = in_place(0, &text, 80, Some(10));
        assert_eq!(n, 9, "one row short of the window");
        assert_eq!(out.lines().count(), 9);
        assert!(
            out.contains("stream 7\n") && !out.contains("stream 8\n"),
            "{out}"
        );
        assert!(
            out.ends_with("... 22 more lines; make the window taller\n"),
            "{out}"
        );
        let (again, _) = in_place(n, &text, 80, Some(10));
        assert!(again.starts_with("\r\x1b[9A"), "{again:?}");
    }

    #[test]
    fn watch_counts_wide_titles_as_one_row_each() {
        let title = "映".repeat(50);
        let (out, n) = in_place(0, &format!("{title}\nnext\n"), 80, None);
        assert_eq!(n, 2);
        let first = out.lines().next().unwrap_or_default();
        assert_eq!(
            first.chars().filter(|&c| c == '映').count(),
            39,
            "78 columns, under 80"
        );
    }

    #[test]
    fn daemon_slow_count() {
        let s = json!({"streams": {"active": 2, "paused": 0, "waiting": 1, "stalled": 0, "slow": 1, "prebuffers": 2, "stall_warnings_total": 3}});
        assert!(daemon_text(&s).contains("0 stalled, 1 slow, 2 prebuffering (3 warnings total)"));
        // An older daemon without the field.
        let s = json!({"streams": {"active": 0}});
        assert!(daemon_text(&s).contains(", — slow, — prebuffering"));
    }

    #[test]
    fn daemon_update_line() {
        let url = "https://github.com/lieranderl/seedpipe/releases/tag/v9.0.0";
        let s =
            json!({"update": {"enabled": true, "latest": "9.0.0", "available": true, "url": url}});
        assert!(
            daemon_text(&s).ends_with(&format!("  update seedpipe 9.0.0 is available: {url}\n")),
            "{}",
            daemon_text(&s)
        );
        for update in [
            json!(null),
            json!({"enabled": true, "latest": "0.0.1", "available": false, "url": url}),
        ] {
            let text = daemon_text(&json!({ "update": update }));
            assert!(!text.contains("update"), "{text}");
        }
    }

    #[test]
    fn torrent_dial_sources_line() {
        let s = json!({
            "name": "x", "info_hash": "ab", "state": "active", "streams": [],
            "dial_sources": {
                "tracker": {"ok": 3, "timeout": 5, "refused": 1, "hung_up": 0, "other": 1},
                "dht": {"ok": 0, "timeout": 4, "refused": 0, "hung_up": 0, "other": 0}
            }
        });
        let text = torrent_text(&s).unwrap_or_default();
        assert!(
            text.contains("  connected by source: dht 0/4, tracker 3/10\n"),
            "{text}"
        );
        let older = json!({"name": "x", "info_hash": "ab", "state": "active", "streams": []});
        let text = torrent_text(&older).unwrap_or_default();
        assert!(!text.contains("by source"), "{text}");
    }

    #[test]
    fn torrent_stream_line() {
        let s = json!({
            "name": "x", "info_hash": "ab", "state": "active",
            "streams": [{"id": 1, "file_path": ["a.mkv"], "read_offset_bytes": 0,
                "buffer_ready_bytes": 4_000_000, "target_window_bytes": 8_000_000,
                "health": "ok", "needed_bytes_per_sec": 1_048_576, "buffer_seconds": 4.0,
                "prebuffer": true}]
        });
        let text = torrent_text(&s).unwrap_or_default();
        assert!(
            text.contains("prebuffer  ok  needs 1.0 MiB/s  buffer 4.0 s"),
            "{text}"
        );
    }
}
