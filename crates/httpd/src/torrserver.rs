//! Native wire adapter for Lampa's TorrServer calls. Media never traverse another server.
use std::{convert::Infallible, sync::Arc, time::Duration};

use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, Path, RawQuery, State},
    http::{HeaderMap, Method, StatusCode, header},
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use seedpipe_engine::{Engine, Entry, Link, TorrentCategory, TorrentDetails};
use seedpipe_types::FileIdx;
use seedpipe_wire::Id20;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::torrserver_cards::Cards;
use crate::{
    Authenticator, DEFAULT_PLAYBACK_TTL_SECS, api, playback_headers, problem::Problem, range,
};

#[derive(Clone)]
struct Compat {
    engine: Engine,
    native: Arc<dyn Authenticator>,
    compat_auth: Arc<dyn Authenticator>,
    cards: Cards,
    warmups: crate::torrserver_warming::Warmups,
}

pub(super) fn routes(
    engine: Engine,
    native: Arc<dyn Authenticator>,
    compat_auth: Arc<dyn Authenticator>,
    cards: Cards,
) -> Router {
    Router::new()
        .route("/", get(|| async { "Seedpipe TorrServer-compatible API" }))
        .route("/echo", get(|| async { "Seedpipe" }))
        .route("/settings", get(settings_get).post(settings))
        .route("/torrents", get(list_get).post(torrents))
        .route("/viewed", post(viewed))
        .route("/cache", post(cache))
        .route("/play/{hash}/{id}", get(play).head(play))
        .route("/stream", get(stream).head(stream))
        .route("/stream/", get(stream).head(stream))
        .route("/stream/{*name}", get(stream).head(stream))
        .route("/download/{size}", get(download).head(download))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .layer(middleware::map_response(no_store))
        .with_state(Compat {
            engine,
            native,
            compat_auth,
            cards,
            warmups: Default::default(),
        })
}

async fn no_store(mut res: Response) -> Response {
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store, no-transform"),
    );
    res.headers_mut().insert(
        header::REFERRER_POLICY,
        header::HeaderValue::from_static("no-referrer"),
    );
    res
}

type Reply = Result<Response, Problem>;
const BAD_BODY: Problem = Problem::new(
    StatusCode::BAD_REQUEST,
    "invalid-torrserver-request",
    "expected a TorrServer JSON action",
);
const BAD_HASH: Problem = Problem::new(
    StatusCode::BAD_REQUEST,
    "invalid-torrserver-hash",
    "expected a 40-digit hexadecimal info hash",
);
const BAD_INDEX: Problem = Problem::new(
    StatusCode::BAD_REQUEST,
    "invalid-torrserver-index",
    "file indices start at 1",
);
const BAD_QUERY: Problem = Problem::new(
    StatusCode::BAD_REQUEST,
    "invalid-torrserver-stream",
    "provide exactly one link, index and play, preload or stat",
);
const NULL_TARGET: Problem = Problem::new(
    StatusCode::SERVICE_UNAVAILABLE,
    "prebuffer-target-pending",
    "no positive prebuffer target is available yet",
)
.with_retry_after("1");

#[derive(Deserialize)]
struct Command {
    action: String,
    #[serde(default)]
    hash: String,
    #[serde(default)]
    link: String,
    title: Option<String>,
    category: Option<String>,
    poster: Option<String>,
    save_to_db: Option<Value>,
    data: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
    file_index: Option<i64>,
    timecode: Option<f64>,
}

// Some Lampa builds send a JSON string using jQuery's form content type. Auth
// and origin checks run before this bounded extractor, including on GET/preload.
fn command(bytes: &[u8]) -> Result<Command, Problem> {
    serde_json::from_slice(bytes).map_err(|_| BAD_BODY)
}
fn hash(raw: &str) -> Result<Id20, Problem> {
    if raw.len() != 40 || !raw.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(BAD_HASH);
    }
    raw.parse().map_err(|_| BAD_HASH)
}
fn idx(one: u32) -> Result<u32, Problem> {
    one.checked_sub(1).ok_or(BAD_INDEX)
}
fn must_index(one: Option<i64>) -> Result<u32, Problem> {
    idx(one.and_then(|n| u32::try_from(n).ok()).ok_or(BAD_INDEX)?)
}
fn file(entry: &Entry, index: u32) -> Result<(), Problem> {
    entry
        .file(index)
        .filter(|f| !f.padding)
        .map(|_| ())
        .ok_or(api::FILE_NOT_FOUND)
}
fn save(v: Option<&Value>) -> Result<bool, Problem> {
    match v {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(v)) => Ok(*v),
        Some(Value::String(s)) if s == "true" || s == "false" => Ok(s == "true"),
        _ => Err(BAD_BODY),
    }
}
async fn settings_get(State(state): State<Compat>) -> Response {
    let (down, up) = state.engine.rate_limits();
    Json(json!({"CacheSize":state.engine.burst_status().cap,"ConnectionsLimit":state.engine.config().peer_target,
                "DownloadRateLimit":down.div_ceil(1024),"UploadRateLimit":up.div_ceil(1024),"UseDisk":false})).into_response()
}
async fn settings(state: State<Compat>, bytes: Bytes) -> Reply {
    if command(&bytes)?.action != "get" {
        return Err(BAD_BODY);
    }
    Ok(settings_get(state).await)
}
fn basic_record(state: &Compat, entry: &Entry) -> Value {
    let s = entry.status();
    let d = entry.details();
    let (down, up) = api::torrent_rates(entry);
    let category = match d.category {
        TorrentCategory::Series => "tv",
        TorrentCategory::None => "movie",
        other => other.as_str(),
    };
    // Values follow TorrServer's TorrentState enum. Only a genuinely unloaded
    // entry advertises "in db"; active handles report their measured state.
    let (stat, label) = if s.error.is_some() {
        (4, "Torrent closed")
    } else if !entry.is_loaded() {
        (5, "Torrent in db")
    } else if s.streams.iter().any(|reader| !reader.prebuffer) {
        (3, "Torrent working")
    } else if !s.streams.is_empty() {
        (2, "Torrent preload")
    } else {
        (0, "Torrent added")
    };
    json!({"title": d.title.as_deref().unwrap_or(entry.name()), "name":entry.name(), "hash":s.info_hash.as_string(),
           "category":category,"poster":d.poster_url.unwrap_or_default(),"timestamp":state.engine.added_at(entry),
           "stat":stat,"stat_string":label,"error":s.error,"torrent_size":entry.total_len(),"download_speed":down,"upload_speed":up,
           "active_peers":s.peers,"connected_seeders":s.connected_seeders,"total_peers":s.known_peers})
}
fn full_record(state: &Compat, entry: &Entry, with_stats: bool, card: Option<Value>) -> Value {
    let mut rec = basic_record(state, entry);
    let hash = entry.info_hash();
    let rows = entry
        .files()
        .into_iter()
        .enumerate()
        .filter(|(_, f)| !f.padding)
        .map(|(i, f)| {
            (
                i as u32,
                json!({"id":i+1, "path":f.path.join("/"), "length":f.len}),
            )
        });
    let mut listing = Vec::new();
    let mut stats = Vec::new();
    for (index, row) in rows {
        if with_stats {
            let mut detailed = row.clone();
            // The token is narrow and expires. Never serialize the management
            // credential. Lampa itself reconstructs legacy URLs; this extra
            // value is intended for players that accept an explicit play URL.
            let file = FileIdx(index);
            if let Ok(Some(query)) =
                state
                    .native
                    .playback_query(hash, Some(file), DEFAULT_PLAYBACK_TTL_SECS)
            {
                let path = crate::entry_stream_path(entry, file);
                detailed["playback_url"] = Value::String(format!("{path}?{query}"));
            }
            if let Ok(Some(query)) =
                state
                    .compat_auth
                    .playback_query(hash, Some(file), DEFAULT_PLAYBACK_TTL_SECS)
            {
                detailed["play_url"] =
                    Value::String(format!("play/{}/{}?{query}", hash.as_string(), index + 1));
            }
            stats.push(detailed);
        }
        listing.push(row);
    }
    let mut data = card.unwrap_or_else(|| json!({}));
    data["TorrServer"] = json!({"Files":listing});
    rec["data"] = Value::String(data.to_string());
    if with_stats {
        rec["file_stats"] = Value::Array(stats);
    }
    rec
}
async fn list_get(
    State(state): State<Compat>,
    axum::extract::Query(page): axum::extract::Query<Page>,
) -> Reply {
    list(&state, page).await
}
#[derive(Default, Deserialize)]
struct Page {
    offset: Option<usize>,
    limit: Option<usize>,
}
async fn list(state: &Compat, page: Page) -> Reply {
    let limit = page.limit.unwrap_or(500);
    if limit == 0 || limit > 500 {
        return Err(BAD_BODY);
    }
    // Sort only lightweight headers (no file lists) for the entire library.
    let mut summaries = state.engine.summaries();
    summaries.sort_by_cached_key(|s| (std::cmp::Reverse(s.added_at), s.info_hash.as_string()));
    let ids = summaries
        .into_iter()
        .skip(page.offset.unwrap_or(0))
        .take(limit)
        .map(|s| s.info_hash)
        .collect::<Vec<_>>();
    let mut cards = state.cards.get(ids.clone()).await?;
    let records = ids
        .into_iter()
        .filter_map(|h| {
            state
                .engine
                .entry(&h)
                .map(|e| full_record(state, &e, false, cards.remove(&h)))
        })
        .collect::<Vec<_>>();
    Ok(Json(records).into_response())
}
async fn torrents(State(state): State<Compat>, bytes: Bytes) -> Reply {
    let c = command(&bytes)?;
    if c.action == "list" {
        return list(
            &state,
            Page {
                offset: c.offset,
                limit: c.limit,
            },
        )
        .await;
    }
    if c.action == "add" {
        let keep = save(c.save_to_db.as_ref())?;
        let card = Cards::parse(c.data.as_deref())?;
        let link = api::add_link(&state.engine, &c.link).await?;
        let cat = match c.category.as_deref() {
            Some("tv" | "series") => TorrentCategory::Series,
            Some("movie") => TorrentCategory::Movie,
            Some("music") => TorrentCategory::Music,
            Some("other") => TorrentCategory::Other,
            _ => TorrentCategory::None,
        };
        let details = TorrentDetails {
            title: c
                .title
                .map(|s| s.strip_prefix("[LAMPA] ").unwrap_or(&s).to_owned()),
            poster_url: c.poster.filter(|p| !p.is_empty()),
            category: cat,
            ..Default::default()
        };
        let (handle, _) = api::resolve(
            &state.engine,
            link,
            details,
            Duration::from_secs(60),
            api::Keeping::asked(!keep),
        )
        .await?;
        let ih = handle.info_hash();
        state.cards.put(ih, card, keep).await?;
        let card = state.cards.get(vec![ih]).await?.remove(&ih);
        return Ok(Json(full_record(&state, &Entry::Active(handle), true, card)).into_response());
    }
    if !matches!(c.action.as_str(), "get" | "drop" | "rem") {
        return Err(BAD_BODY);
    }
    let h = hash(&c.hash)?;
    let entry = api::get_entry(&state.engine, &c.hash)?;
    match c.action.as_str() {
        "get" => {
            let card = state.cards.get(vec![h]).await?.remove(&h);
            Ok(Json(full_record(&state, &entry, true, card)).into_response())
        }
        "drop" => {
            state.warmups.cancel_torrent(&state.engine, h).await;
            // Reuse the engine's race-checked idle transition. An existing native
            // stream always wins. A delayed unload is a 202, not false success.
            let unloaded = state.engine.unload_if_idle(&h).await;
            let status = if unloaded {
                StatusCode::OK
            } else {
                StatusCode::ACCEPTED
            };
            Ok((
                status,
                Json(json!({"unloaded":unloaded, "compat_preloads":"released"})),
            )
                .into_response())
        }
        "rem" => {
            api::remove_torrent(&state.engine, h).await?;
            state.cards.remove(h).await?;
            Ok(Json(Value::Null).into_response())
        }
        _ => Err(BAD_BODY),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Mode {
    Play,
    Preload,
    Stat,
}

/// A parsed `/stream` query. `magnet` is present only when the caller supplied
/// a magnet URI rather than the usual 40-character info hash; only that form
/// may register an unknown torrent in the compatibility streaming shortcut.
#[derive(Clone, Debug)]
pub(super) struct StreamQuery {
    pub(super) info_hash: Id20,
    pub(super) file: u32,
    pub(super) mode: Mode,
    pub(super) magnet: Option<Link>,
}

/// Parsed identity is shared with the optional scoped player gate, so the
/// two layers cannot disagree on duplicate keys or ambiguous modes.
pub(super) fn parse_query(query: Option<&str>) -> Result<StreamQuery, Problem> {
    let (mut target, mut i, mut op) = (None::<(Id20, Option<Link>)>, None::<u32>, None::<Mode>);
    for (key, val) in url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        match key.as_ref() {
            "link" if target.is_none() => target = Some(stream_link(&val)?),
            "index" if i.is_none() => i = Some(idx(val.parse().map_err(|_| BAD_INDEX)?)?),
            "play" | "preload" | "stat" if op.is_none() && val.is_empty() => {
                op = Some(match key.as_ref() {
                    "play" => Mode::Play,
                    "preload" => Mode::Preload,
                    _ => Mode::Stat,
                });
            }
            "link" | "index" | "play" | "preload" | "stat" => return Err(BAD_QUERY),
            _ => {} // harmless client cache-busters
        }
    }
    let (info_hash, magnet) = target.ok_or(BAD_QUERY)?;
    Ok(StreamQuery {
        info_hash,
        file: i.ok_or(BAD_QUERY)?,
        mode: op.ok_or(BAD_QUERY)?,
        magnet,
    })
}

/// The stock Lampa client sends a 40-character info hash. PidTor NextGen's
/// client-side TorrServer path sends the full magnet (with its trackers);
/// accepting that form here lets it open a file without a prior `add`.
fn stream_link(value: &str) -> Result<(Id20, Option<Link>), Problem> {
    if value.starts_with("magnet:") {
        let link = Link::parse(value).map_err(|_| BAD_HASH)?;
        if let Link::Magnet { info_hash, .. } = &link {
            return Ok((*info_hash, Some(link)));
        }
        return Err(BAD_HASH);
    }
    Ok((hash(value)?, None))
}

/// Parse the same canonical media target in both the auth gate and handler.
/// No percent aliases, ambiguous trailing segments or alternate index spelling.
pub(super) fn play_target(uri: &axum::http::Uri) -> Option<(Id20, u32)> {
    let relative = uri.path().strip_prefix("/torrserver/")?;
    let relative = if let Some(private) = relative.strip_prefix("p/") {
        let (key, rest) = private.split_once('/')?;
        if key.len() != 64 || !key.bytes().all(|c| matches!(c,b'0'..=b'9'|b'a'..=b'f')) {
            return None;
        }
        rest
    } else {
        relative
    };
    let (h, id) = relative.strip_prefix("play/")?.split_once('/')?;
    let hash = hash(h).ok()?;
    if hash.as_string() != h {
        return None;
    }
    let one: u32 = id.parse().ok()?;
    if one.to_string() != id {
        return None;
    }
    Some((hash, idx(one).ok()?))
}

async fn play(
    State(state): State<Compat>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    method: Method,
    headers: HeaderMap,
) -> Reply {
    let (hash, file) = play_target(&uri).ok_or(BAD_QUERY)?;
    Ok(playback_headers(
        crate::serve_stream(
            state.engine,
            &hash.as_string(),
            &file.to_string(),
            &method,
            &headers,
        )
        .await,
    )
    .await)
}

async fn stream(
    State(state): State<Compat>,
    RawQuery(q): RawQuery,
    method: Method,
    headers: HeaderMap,
) -> Reply {
    let StreamQuery {
        info_hash,
        file,
        mode,
        magnet,
    } = parse_query(q.as_deref())?;
    let hash = info_hash.as_string();
    let index = file.to_string();
    if mode != Mode::Play && method == Method::HEAD {
        return Err(Problem::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "get-required",
            "preload and stat require GET",
        ));
    }
    // PidTor NextGen's direct client TorrServer link is
    // `/stream?link=<magnet>&index=N&play`; it does not announce the torrent to
    // this server first. Register that link as the native stream shortcut's
    // temporary play does, but only for a request that carries Basic auth:
    // the private player namespace's AuthorizedPlay grant must not start a
    // download of its own. Reopening the same magnet URL joins the lookup or
    // re-adds a temporary torrent later.
    if let Some(link) = magnet
        && state.engine.entry(&info_hash).is_none()
        && headers.contains_key(header::AUTHORIZATION)
    {
        let wait = crate::play::play_wait(state.engine.config().metadata_timeout);
        let (torrent, _) = api::resolve(
            &state.engine,
            link,
            TorrentDetails::default(),
            wait,
            api::Keeping::Temporary,
        )
        .await?;
        torrent.touch();
    }
    if mode == Mode::Play {
        return Ok(playback_headers(
            crate::serve_stream(state.engine, &hash, &index, &method, &headers).await,
        )
        .await);
    }
    let pb = state
        .warmups
        .progress(&state.engine, info_hash, file, mode == Mode::Preload)
        .await?;
    if pb.target_bytes == 0 {
        return Err(NULL_TARGET);
    }
    let entry = api::get_entry(&state.engine, &hash)?;
    let mut rec = basic_record(&state, &entry);
    let Some(obj) = rec.as_object_mut() else {
        return Err(BAD_BODY);
    };
    obj.extend([
        ("preloaded_bytes".into(), json!(pb.ready_bytes)),
        ("preloaded_bytes_total".into(), json!(pb.ready_bytes)),
        ("preload_size".into(), json!(pb.target_bytes)),
        ("percent".into(), json!(pb.percent)),
        ("ready".into(), json!(pb.ready)),
        ("health".into(), json!(pb.health)),
        ("eta_ms".into(), json!(pb.eta_ms)),
        ("download_speed".into(), json!(pb.download_bytes_per_sec)),
    ]);
    Ok(Json(rec).into_response())
}

/// A file-relative resume time in seconds, as TorrServer/Lampa exchange it.
/// The shared engine store, rather than a second compatibility DB, owns it.
async fn viewed(State(state): State<Compat>, bytes: Bytes) -> Reply {
    let c = command(&bytes)?;
    let h = hash(&c.hash)?;
    let entry = api::get_entry(&state.engine, &c.hash)?;
    match c.action.as_str() {
        "list" => {
            let record = state.engine.record(&h);
            let mut rows = Vec::new();
            if let Some(record) = record {
                for (i, f) in record.files.iter().enumerate().filter(|(_, f)| !f.padding) {
                    let i = i as u32;
                    let mark = record.resume_of(i);
                    let time = mark.and_then(|m| m.time_ms(f.len));
                    let watched = record.watched_at(i);
                    if let Some(ms) = time.or(watched.map(|_| 0)) {
                        rows.push(
                            json!({"hash":c.hash,"file_index":i+1,"timecode":ms as f64/1000.0}),
                        );
                    }
                }
            }
            Ok(Json(rows).into_response())
        }
        "set" | "rem" => {
            // TorrServer's -1 deletes this hash's marks, not the torrent.
            if c.action == "rem" && c.file_index == Some(-1) {
                if let Some(rec) = state.engine.record(&h) {
                    let marked: std::collections::BTreeSet<_> = rec
                        .resume
                        .iter()
                        .map(|m| m.file)
                        .chain(rec.watched.iter().map(|w| w.file))
                        .collect();
                    for i in marked {
                        api::resume_result(&state.engine, state.engine.clear_resume(h, i).await)?;
                    }
                }
                return Ok(Json(Value::Null).into_response());
            }
            let i = must_index(c.file_index)?;
            file(&entry, i)?;
            let seconds = if c.action == "set" {
                c.timecode.unwrap_or(0.0)
            } else {
                0.0
            };
            if !seconds.is_finite() || !(0.0..(u64::MAX as f64 / 1000.0)).contains(&seconds) {
                return Err(BAD_BODY);
            }
            let update = if seconds == 0.0 {
                state.engine.clear_resume(h, i).await
            } else {
                state
                    .engine
                    .set_resume_time(h, i, (seconds * 1000.0).round() as u64, None)
                    .await
            };
            api::resume_result(&state.engine, update)?;
            Ok(Json(Value::Null).into_response())
        }
        _ => Err(BAD_BODY),
    }
}

// Lampa's player displays a per-piece view around its current reader. A
// torrent may span millions of pieces: expose bounded windows, and say so,
// instead of building a bitmap proportional to the entire torrent on every poll.
async fn cache(State(state): State<Compat>, bytes: Bytes) -> Reply {
    let c = command(&bytes)?;
    if c.action != "get" {
        return Err(BAD_BODY);
    }
    let h = hash(&c.hash)?;
    let entry = api::get_entry(&state.engine, &c.hash)?;
    let mut readers = Vec::new();
    let mut pieces = serde_json::Map::new();
    let (piece_len, total) = match &entry {
        Entry::Stored(record) => (record.piece_len, record.pieces),
        Entry::Active(t) => {
            let geometry = &t.meta().geometry;
            let len = u64::from(geometry.piece_len());
            for reader in t.stream_statuses().into_iter().take(16) {
                let Some(f) = t.meta().file(reader.file) else {
                    continue;
                };
                if reader.pos >= reader.end || len == 0 {
                    continue;
                }
                let piece = |b: u64| (f.offset.saturating_add(b) / len) as u32;
                let start = piece(reader.start);
                let current = piece(reader.pos);
                let terminal = piece(reader.end - 1);
                let end = terminal.min(current.saturating_add(127));
                readers.push(json!({"Start":start,"Reader":current,"End":end}));
                for p in current..=end {
                    let id = seedpipe_types::PieceIdx(p);
                    let size = geometry.piece_size(id);
                    let verified = t.has_piece(id);
                    pieces.insert(
                        p.to_string(),
                        json!({"Id":p,"Length":size,"Completed":verified}),
                    );
                }
            }
            (geometry.piece_len(), geometry.num_pieces())
        }
    };
    Ok(Json(
        json!({"Hash":h.as_string(),"Capacity":state.engine.burst_status().cap,
        "PiecesLength":piece_len,"PiecesCount":total,"Torrent":basic_record(&state,&entry),
        "Readers":readers,"Pieces":pieces,"piece_window_limit":128}),
    )
    .into_response())
}

#[derive(Deserialize)]
struct DownloadPath {
    size: u32,
}
async fn download(
    Path(DownloadPath { size }): Path<DownloadPath>,
    method: Method,
    headers: HeaderMap,
) -> Reply {
    if !(1..=4096).contains(&size) {
        return Err(Problem::new(
            StatusCode::BAD_REQUEST,
            "invalid-test-size",
            "size must be 1..4096 MiB",
        ));
    }
    let total = u64::from(size) << 20;
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|r| range::parse(r, total))
        .unwrap_or(range::RangeReq::Full);
    let mut builder = Response::builder()
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_TYPE, "application/octet-stream");
    let len = match range {
        range::RangeReq::Full => total,
        range::RangeReq::Unsatisfiable => {
            return Ok((
                StatusCode::RANGE_NOT_SATISFIABLE,
                [(header::CONTENT_RANGE, format!("bytes */{total}"))],
            )
                .into_response());
        }
        range::RangeReq::Partial { start, end } => {
            builder = builder.status(StatusCode::PARTIAL_CONTENT).header(
                header::CONTENT_RANGE,
                format!("bytes {start}-{end}/{total}"),
            );
            end - start + 1
        }
    };
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        // A reusable high-entropy block avoids falsely high results through
        // a proxy that compresses zeroes; never allocate proportional to size.
        use ring::rand::{SecureRandom, SystemRandom};
        static BLOCK: std::sync::OnceLock<Option<Bytes>> = std::sync::OnceLock::new();
        let block = BLOCK
            .get_or_init(|| {
                let mut data = vec![0u8; 256 * 1024];
                SystemRandom::new()
                    .fill(&mut data)
                    .ok()
                    .map(|()| Bytes::from(data))
            })
            .as_ref()
            .ok_or(Problem::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "speed-test-unavailable",
                "could not initialize test payload",
            ))?
            .clone();
        Body::from_stream(futures::stream::unfold(
            (len, block),
            |(remaining, block)| async move {
                if remaining == 0 {
                    return None;
                }
                let n = remaining.min(block.len() as u64) as usize;
                Some((
                    Ok::<_, Infallible>(block.slice(..n)),
                    (remaining - n as u64, block),
                ))
            },
        ))
    };
    builder
        .header(header::CONTENT_LENGTH, len.to_string())
        .header(header::CONTENT_ENCODING, "identity")
        .body(body)
        .map_err(|_| {
            Problem::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "speed-test-response",
                "could not construct response",
            )
        })
}
