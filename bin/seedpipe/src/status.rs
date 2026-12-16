//! Console status: what each torrent and stream is doing, redrawn in place on a
//! terminal (log lines print above it, notable events show inside it), or plain
//! lines every 10 s otherwise.

use std::{
    collections::{HashMap, VecDeque},
    ffi::OsStr,
    io::{IsTerminal, Write},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use seedpipe_engine::{Engine, Id20, StreamHealth, StreamStatus, TorrentStatus};
use seedpipe_types::ReaderId;

use crate::units;

/// A stream waiting this long for data is shown as stalled.
const STALLED: Duration = Duration::from_secs(3);
/// ... and this long as stuck.
const STUCK: Duration = Duration::from_secs(10);

/// How many recent events the status block shows.
const EVENTS_SHOWN: usize = 4;
/// Events older than this drop out of the block.
const EVENT_TTL: Duration = Duration::from_secs(120);

/// Whether stderr is a terminal that interprets ANSI escapes, which the live
/// block and in-place progress need. A Windows console does once virtual
/// terminal processing is on, which the first call switches on; where that
/// fails (a legacy console, or stdout redirected away from it), output stays
/// plain lines.
pub fn ansi() -> bool {
    static ANSI: OnceLock<bool> = OnceLock::new();
    *ANSI.get_or_init(|| std::io::stderr().is_terminal() && virtual_terminal())
}

#[cfg(windows)]
fn virtual_terminal() -> bool {
    anstyle_query::windows::enable_ansi_colors().unwrap_or(false)
}

#[cfg(not(windows))]
fn virtual_terminal() -> bool {
    true
}

/// Whether stderr output may be coloured: an ANSI terminal, and `NO_COLOR`
/// unset or empty (<https://no-color.org>). Cursor movement is not colour, so
/// the live block still redraws in place without it.
pub fn color() -> bool {
    ansi() && !no_color(std::env::var_os("NO_COLOR").as_deref())
}

/// `NO_COLOR` turns colour off when it is set to anything but the empty string.
fn no_color(value: Option<&OsStr>) -> bool {
    value.is_some_and(|v| !v.is_empty())
}

/// The terminal's status block and recent events, shared by the status task, the
/// log writer and the events layer.
struct Console {
    /// Lines of the block currently on screen.
    drawn: usize,
    /// The block's last rendering (already fitted to the width), repainted after
    /// each log line so the block never disappears between ticks.
    block: Vec<String>,
    events: VecDeque<(Instant, tracing::Level, String)>,
    /// Lines shown above the torrents (prebuffer progress), and whether they go
    /// once a player stream opens.
    banner: Vec<String>,
    banner_until_player: bool,
}

static CONSOLE: Mutex<Console> = Mutex::new(Console {
    drawn: 0,
    block: Vec::new(),
    events: VecDeque::new(),
    banner: Vec::new(),
    banner_until_player: false,
});

fn console() -> std::sync::MutexGuard<'static, Console> {
    CONSOLE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Console {
    /// Erase the block (cursor ends at its first line).
    fn clear(&mut self, out: &mut impl Write) {
        if self.drawn > 0 {
            // Up to the block's first line, then clear to the end of the screen.
            let _ = write!(out, "\r\x1b[{}A\x1b[J", self.drawn);
            self.drawn = 0;
        }
    }

    fn paint(&mut self, out: &mut impl Write) {
        for l in &self.block {
            let _ = writeln!(out, "{l}");
        }
        self.drawn = self.block.len();
    }
}

/// Log writer for `tracing_subscriber` while the block is live: erase the block,
/// print the log line, repaint the block below it. Logs scroll above a block that
/// stays at the bottom.
pub struct LogWriter;

impl LogWriter {
    fn emit(buf: &[u8]) -> std::io::Result<()> {
        let mut c = console();
        let mut err = std::io::stderr().lock();
        c.clear(&mut err);
        let r = err.write_all(buf);
        if buf.ends_with(b"\n") {
            c.paint(&mut err);
        }
        let _ = err.flush();
        r
    }
}

impl Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        Self::emit(buf).map(|()| buf.len())
    }

    fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
        Self::emit(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        std::io::stderr().flush()
    }
}

/// Show `lines` at the top of the live block from the next redraw on (empty
/// clears it). With `until_player`, they go once a player stream opens.
pub fn set_banner(lines: Vec<String>, until_player: bool) {
    let mut c = console();
    c.banner = lines;
    c.banner_until_player = until_player;
}

/// Remove the status block for good (on exit).
pub fn erase() {
    let mut c = console();
    let mut err = std::io::stderr().lock();
    c.clear(&mut err);
    c.block.clear();
    let _ = err.flush();
}

/// A `tracing` layer that keeps notable events (warnings and errors from seedpipe,
/// stream open/close) for the block's "recent" section, whatever the log level.
pub struct EventsLayer;

/// Collects an event's message and fields into one line.
#[derive(Default)]
pub(crate) struct Line(pub(crate) String, pub(crate) String);

impl tracing::field::Visit for Line {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        use std::fmt::Write as _;
        if field.name() == "message" {
            let _ = write!(self.0, "{value:?}");
        } else {
            let _ = write!(self.1, " {}={value:?}", field.name());
        }
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        use std::fmt::Write as _;
        if field.name() == "message" {
            self.0.push_str(value);
        } else {
            let _ = write!(self.1, " {}={value}", field.name());
        }
    }
}

/// Whether an event belongs in the recent list.
fn notable(meta: &tracing::Metadata<'_>) -> bool {
    let ours = meta.target().starts_with("seedpipe");
    match *meta.level() {
        tracing::Level::ERROR => true,
        tracing::Level::WARN => ours,
        // Stream opened (engine root) and closed (reader).
        tracing::Level::INFO => {
            matches!(meta.target(), "seedpipe_engine" | "seedpipe_engine::reader")
        }
        _ => false,
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for EventsLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        let meta = event.metadata();
        if !notable(meta) {
            return;
        }
        let mut line = Line::default();
        event.record(&mut line);
        let mut c = console();
        c.events.push_back((
            Instant::now(),
            *meta.level(),
            format!("{}{}", line.0, line.1),
        ));
        while c.events.len() > EVENTS_SHOWN {
            c.events.pop_front();
        }
    }
}

/// The recent-events lines of the block.
fn event_lines(color: bool) -> Vec<String> {
    let (warn, dim, reset) = if color {
        ("\x1b[31m", "\x1b[2m", "\x1b[0m")
    } else {
        ("", "", "")
    };
    let now = Instant::now();
    let mut c = console();
    c.events
        .retain(|(t, _, _)| now.duration_since(*t) < EVENT_TTL);
    c.events
        .iter()
        .map(|(t, level, msg)| {
            let ago = now.duration_since(*t).as_secs();
            if *level <= tracing::Level::WARN {
                format!("  {dim}{ago:>3}s ago{reset} {warn}{level} {msg}{reset}")
            } else {
                format!("  {dim}{ago:>3}s ago {msg}{reset}")
            }
        })
        .collect()
}

#[derive(Default)]
struct Rates {
    last: Option<Instant>,
    torrents: HashMap<Id20, (u64, u64, f64, f64)>,
    streams: HashMap<(Id20, ReaderId), (u64, f64)>,
}

/// Exponentially smoothed rate from a counter delta.
fn smooth(prev: f64, delta: u64, dt: f64) -> f64 {
    let now = delta as f64 / dt.max(1e-3);
    if prev == 0.0 {
        now
    } else {
        prev * 0.5 + now * 0.5
    }
}

impl Rates {
    /// Updates the rates and returns, per torrent, (down, up) and per stream its rate.
    fn update(&mut self, all: &[TorrentStatus]) -> HashMap<Id20, (f64, f64)> {
        let now = Instant::now();
        let dt = self
            .last
            .map_or(0.0, |t| now.duration_since(t).as_secs_f64());
        self.last = Some(now);
        let mut out = HashMap::new();
        let mut torrents = HashMap::new();
        let mut streams = HashMap::new();
        for t in all {
            let (rx, tx, down, up) = match self.torrents.get(&t.info_hash) {
                Some(&(rx, tx, d, u)) if dt > 0.0 => (
                    t.bytes_received,
                    t.bytes_sent,
                    smooth(d, t.bytes_received.saturating_sub(rx), dt),
                    smooth(u, t.bytes_sent.saturating_sub(tx), dt),
                ),
                _ => (t.bytes_received, t.bytes_sent, 0.0, 0.0),
            };
            torrents.insert(t.info_hash, (rx, tx, down, up));
            out.insert(t.info_hash, (down, up));
            for s in &t.streams {
                let key = (t.info_hash, s.id);
                let rate = match self.streams.get(&key) {
                    Some(&(served, r)) if dt > 0.0 => {
                        smooth(r, s.served.saturating_sub(served), dt)
                    }
                    _ => 0.0,
                };
                streams.insert(key, (s.served, rate));
            }
        }
        self.torrents = torrents;
        self.streams = streams;
        out
    }

    fn stream(&self, ih: Id20, id: ReaderId) -> f64 {
        self.streams.get(&(ih, id)).map_or(0.0, |s| s.1)
    }
}

/// A smoothed rate in bytes/s, as `1.2 MiB/s`.
fn rate(bps: f64) -> String {
    units::rate(bps as u64)
}

/// `1.2 MiB/s, needs 2.5 MiB/s` (the second part only when the media rate is known).
fn rates_vs(download_bps: u64, needed_bps: Option<u64>) -> String {
    match needed_bps {
        Some(n) => format!("{}, needs {}", units::rate(download_bps), units::rate(n)),
        None => units::rate(download_bps),
    }
}

/// Prebuffer progress, 0..=100 (100 only once ready).
pub fn percent(ready_bytes: u64, target_bytes: u64, ready: bool) -> u8 {
    if ready {
        return 100;
    }
    let p = ready_bytes.saturating_mul(100) / target_bytes.max(1);
    p.min(99) as u8
}

/// `Auto: 12 s` (the seconds Auto chose), or `Auto: measuring` while it waits
/// for the media rate; None for a fixed number of seconds.
pub fn auto_label(auto: bool, seconds: Option<f64>) -> Option<String> {
    auto.then(|| match seconds {
        Some(s) => format!("Auto: {s:.0} s"),
        None => "Auto: measuring".to_owned(),
    })
}

/// `buffering 42% (3.1 of 7.5 MiB, 1.2 MiB/s, needs 2.5 MiB/s)`, with Auto's
/// choice first when there is one (`auto`, from [`auto_label`]).
pub fn prebuffer_line(
    auto: Option<&str>,
    percent: u8,
    ready_bytes: u64,
    target_bytes: u64,
    download_bps: u64,
    needed_bps: Option<u64>,
) -> String {
    format!(
        "buffering {percent}% ({}{} of {}, {})",
        auto.map_or(String::new(), |a| format!("{a}, ")),
        units::size(ready_bytes),
        units::size(target_bytes),
        rates_vs(download_bps, needed_bps)
    )
}

/// `memory holds 4 s of the 10 s asked; a larger --cache holds more`, when the
/// cache cannot hold all the seconds asked and the media rate is known.
pub fn memory_line(
    limited: bool,
    target_bytes: u64,
    asked_bytes: u64,
    needed_bps: Option<u64>,
) -> Option<String> {
    let rate = needed_bps.filter(|&r| r > 0 && limited)?;
    Some(format!(
        "memory holds {} s of the {} s asked; a larger --cache holds more",
        target_bytes / rate,
        asked_bytes.div_ceil(rate)
    ))
}

/// `connection too slow for smooth playback (1.2 MiB/s, needs 2.5 MiB/s)`.
pub fn too_slow_line(download_bps: u64, needed_bps: Option<u64>) -> String {
    format!(
        "connection too slow for smooth playback ({})",
        rates_vs(download_bps, needed_bps)
    )
}

/// Prebuffer progress on stderr: one line rewritten in place on a terminal,
/// else only the line saying the buffer is full. Too-slow warnings print once
/// per episode either way (in red where colour is on).
pub struct Progress {
    tty: bool,
    color: bool,
    /// Print progress lines (warnings print regardless).
    show: bool,
    slow: bool,
    /// Without a terminal: the full-buffer line was printed.
    done: bool,
    /// A progress line is on screen without its newline.
    open: bool,
    /// The memory note was printed.
    memory: bool,
    /// Auto's choice for the next line ([`auto_label`]).
    auto: Option<String>,
}

impl Progress {
    pub fn new(show: bool) -> Self {
        Self {
            tty: ansi(),
            color: color(),
            show,
            slow: false,
            done: false,
            open: false,
            memory: false,
            auto: None,
        }
    }

    /// Once, when the cache cannot hold all the seconds asked
    /// (`memory_limited`): how many it holds. Nothing while the media rate is
    /// unknown.
    pub fn memory(
        &mut self,
        limited: bool,
        target_bytes: u64,
        asked_bytes: u64,
        needed_bps: Option<u64>,
    ) {
        let Some(line) = memory_line(limited, target_bytes, asked_bytes, needed_bps) else {
            return;
        };
        if self.memory {
            return;
        }
        self.memory = true;
        let mut err = std::io::stderr().lock();
        if self.open {
            let _ = writeln!(err);
            self.open = false;
        }
        let _ = writeln!(err, "{line}");
    }

    /// What Auto chose, shown from the next [`Self::update`] on (None for a
    /// fixed number of seconds).
    pub fn auto(&mut self, label: Option<String>) {
        self.auto = label;
    }

    /// Report one poll of the session.
    pub fn update(
        &mut self,
        percent: u8,
        ready_bytes: u64,
        target_bytes: u64,
        download_bps: u64,
        needed_bps: Option<u64>,
        too_slow: bool,
    ) {
        let mut err = std::io::stderr().lock();
        if too_slow && !self.slow {
            let warn = too_slow_line(download_bps, needed_bps);
            if self.color {
                let _ = writeln!(err, "\r\x1b[K\x1b[31mwarning: {warn}\x1b[0m");
            } else if self.tty {
                let _ = writeln!(err, "\r\x1b[Kwarning: {warn}");
            } else {
                let _ = writeln!(err, "warning: {warn}");
            }
            self.open = false;
        }
        self.slow = too_slow;
        if !self.show {
            return;
        }
        let line = prebuffer_line(
            self.auto.as_deref(),
            percent,
            ready_bytes,
            target_bytes,
            download_bps,
            needed_bps,
        );
        if self.tty {
            let width = terminal_size::terminal_size_of(&err).map_or(120, |(w, _)| w.0 as usize);
            let _ = write!(err, "\r\x1b[K{}", fit(&line, width.max(20)));
            self.open = true;
        } else if percent >= 100 && !self.done {
            let _ = writeln!(err, "{line}");
            self.done = true;
        }
        let _ = err.flush();
    }

    /// End the progress line (call once the wait is over).
    pub fn finish(&mut self) {
        if self.open {
            let mut err = std::io::stderr().lock();
            let _ = writeln!(err);
            let _ = err.flush();
            self.open = false;
        }
    }
}

fn secs(d: Duration) -> String {
    format!("{:.1}s", d.as_secs_f64())
}

/// What a stream is doing, and whether it needs attention.
fn stream_state(s: &StreamStatus) -> (String, bool) {
    if s.prebuffer {
        return ("prebuffer".into(), false);
    }
    match s.waiting {
        Some(w) if w >= STUCK => (format!("STUCK waiting {}", secs(w)), true),
        Some(w) if w >= STALLED => (format!("stalled {}", secs(w)), true),
        Some(w) => (format!("buffering {}", secs(w)), false),
        None if s.paused => ("paused".into(), false),
        None if s.pos >= s.end => ("done".into(), false),
        None => ("playing".into(), false),
    }
}

/// The health verdict worth showing for a stream (too slow or marginal), coloured
/// red or yellow.
fn health_note(s: &StreamStatus, color: bool) -> Option<String> {
    let (what, c) = match s.health {
        StreamHealth::TooSlow => ("too slow", "\x1b[31m"),
        StreamHealth::Marginal => ("marginal", "\x1b[33m"),
        StreamHealth::Ok | StreamHealth::Unknown => return None,
    };
    let (c, reset) = if color { (c, "\x1b[0m") } else { ("", "") };
    Some(format!(
        "{c}{what}: {}{reset}",
        rates_vs(s.download_bps, s.needed_bps)
    ))
}

fn file_name(engine: &Engine, ih: &Id20, s: &StreamStatus) -> String {
    engine
        .get(ih)
        .and_then(|t| t.meta().file(s.file).map(|f| f.path.join("/")))
        .unwrap_or_else(|| format!("file {}", s.file.0))
}

fn lines(engine: &Engine, all: &[TorrentStatus], rates: &mut Rates, color: bool) -> Vec<String> {
    let tr = rates.update(all);
    let (warn, bold, dim, reset) = if color {
        ("\x1b[31m", "\x1b[1m", "\x1b[2m", "\x1b[0m")
    } else {
        ("", "", "", "")
    };
    let mut out = Vec::new();
    for t in all {
        let (down, up) = tr.get(&t.info_hash).copied().unwrap_or_default();
        let fails = if t.pieces_failed > 0 {
            format!("  {warn}{} bad pieces{reset}", t.pieces_failed)
        } else {
            String::new()
        };
        let no_peers = if t.peers == 0 {
            format!("  {warn}no peers yet{reset}")
        } else {
            String::new()
        };
        out.push(format!(
            "{bold}{}{reset}  peers {}/{}  down {}  up {}  got {}  cache {}/{} pieces{fails}{no_peers}",
            t.name,
            t.peers,
            t.peer_target,
            rate(down),
            rate(up),
            units::size(t.bytes_received),
            t.pieces_resident,
            t.pieces_total,
        ));
        for s in &t.streams {
            let (state, alert) = stream_state(s);
            let state = if alert {
                format!("{warn}{state}{reset}")
            } else {
                state
            };
            let state = match health_note(s, color) {
                Some(h) => format!("{state}  {h}"),
                None => state,
            };
            let len = s.end.max(1);
            out.push(format!(
                "  {dim}#{}{reset} {}  at {} / {} ({:.1}%)  sent {}  {}  {state}  {dim}{}{reset}",
                s.id.0,
                file_name(engine, &t.info_hash, s),
                units::size(s.pos),
                units::size(s.end),
                s.pos as f64 * 100.0 / len as f64,
                units::size(s.served),
                rate(rates.stream(t.info_hash, s.id)),
                secs(s.age),
            ));
        }
    }
    out
}

/// Terminal columns `c` may take: 2 for East Asian wide and fullwidth
/// characters and emoji, else 1. The blocks are taken whole, so a few narrow
/// symbols count 2: a line then ends a little early, but never wraps. (A small
/// table in place of a Unicode width crate.)
fn columns(c: char) -> usize {
    match u32::from(c) {
        0x1100..=0x115F
        | 0x231A..=0x231B
        | 0x2329..=0x232A
        | 0x23E9..=0x23F3
        | 0x25FD..=0x25FE
        | 0x2600..=0x27BF
        | 0x2B1B..=0x2B1C
        | 0x2B50
        | 0x2B55
        | 0x2E80..=0x303E
        | 0x3040..=0xA4CF
        | 0xA960..=0xA97F
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE10..=0xFE19
        | 0xFE30..=0xFE6F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x16FE0..=0x1B2FF
        | 0x1F000..=0x1FAFF
        | 0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}

/// Cut a line to fewer than `width` terminal columns (escape sequences take
/// none; see [`columns`]) so it never wraps; wrapping would break the
/// in-place redraw.
pub(crate) fn fit(line: &str, width: usize) -> String {
    let mut out = String::new();
    let mut visible = 0;
    let mut chars = line.chars().peekable();
    let mut cut = false;
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            out.push(c);
            for e in chars.by_ref() {
                out.push(e);
                if e.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        let w = columns(c);
        if cut || visible + w >= width {
            cut = true;
            continue;
        }
        out.push(c);
        visible += w;
    }
    if cut {
        out.push_str("\x1b[0m");
    }
    out
}

/// Run until aborted: redraw every second on a terminal (when `live`), else print
/// every 10 s.
pub async fn run(engine: Engine, live: bool) {
    let tty = live && ansi();
    let color = tty && color();
    let every = if tty {
        Duration::from_secs(1)
    } else {
        Duration::from_secs(10)
    };
    let mut rates = Rates::default();
    let mut tick = tokio::time::interval(every);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        let all: Vec<TorrentStatus> = engine.list().iter().map(|t| t.status()).collect();
        let mut text = lines(&engine, &all, &mut rates, color);
        if tty {
            let mut c = console();
            if c.banner_until_player && all.iter().any(|t| t.streams.iter().any(|s| !s.prebuffer)) {
                c.banner.clear();
            }
            text.splice(0..0, c.banner.iter().cloned());
            drop(c);
            let recent = event_lines(color);
            if !recent.is_empty() {
                let (dim, reset) = if color {
                    ("\x1b[2m", "\x1b[0m")
                } else {
                    ("", "")
                };
                text.push(format!("{dim}recent:{reset}"));
                text.extend(recent);
            }
        }
        let mut c = console();
        let mut err = std::io::stderr().lock();
        if tty {
            let width = terminal_size::terminal_size_of(&err)
                .map_or(120, |(w, _)| w.0 as usize)
                .max(20);
            c.clear(&mut err);
            c.block = text.iter().map(|l| fit(l, width)).collect();
            c.paint(&mut err);
        } else {
            for l in &text {
                let _ = writeln!(err, "{l}");
            }
        }
        let _ = err.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_line_names_the_seconds_held() {
        let mib = 1 << 20;
        assert_eq!(
            memory_line(true, 8 * mib, 20 * mib, Some(2 * mib)).as_deref(),
            Some("memory holds 4 s of the 10 s asked; a larger --cache holds more")
        );
        assert_eq!(memory_line(false, 8 * mib, 20 * mib, Some(2 * mib)), None);
        assert_eq!(memory_line(true, 8 * mib, 20 * mib, None), None);
    }

    #[test]
    fn no_color_needs_a_nonempty_value() {
        assert!(!no_color(None));
        assert!(!no_color(Some(OsStr::new(""))));
        assert!(no_color(Some(OsStr::new("1"))));
        assert!(no_color(Some(OsStr::new("false"))), "any value counts");
    }

    #[test]
    fn fit_ignores_escapes() {
        assert_eq!(fit("\x1b[1mabc\x1b[0m", 10), "\x1b[1mabc\x1b[0m");
        assert_eq!(fit("abcdef", 4), "abc\x1b[0m");
    }

    #[test]
    fn fit_counts_wide_characters_twice() {
        assert_eq!(
            fit("映画のタイトル", 8),
            "映画の\x1b[0m",
            "three take six columns"
        );
        assert_eq!(fit("a🎬b", 4), "a🎬\x1b[0m");
        assert_eq!(fit("映a", 3), "映\x1b[0m", "nothing narrower after a cut");
        assert_eq!(fit("Amélie", 10), "Amélie");
    }

    #[test]
    fn states() {
        let mut s = StreamStatus {
            id: ReaderId(1),
            file: seedpipe_types::FileIdx(0),
            start: 0,
            end: 100,
            pos: 10,
            served: 10,
            age: Duration::from_secs(5),
            waiting: None,
            paused: false,
            health: StreamHealth::Unknown,
            needed_bps: None,
            download_bps: 0,
            prebuffer: false,
        };
        assert_eq!(stream_state(&s).0, "playing");
        s.waiting = Some(Duration::from_secs(4));
        assert!(stream_state(&s).1);
        s.waiting = Some(Duration::from_secs(11));
        assert!(stream_state(&s).0.starts_with("STUCK"));
        s.waiting = None;
        s.paused = true;
        assert_eq!(stream_state(&s).0, "paused");
        assert_eq!(health_note(&s, false), None);
        s.health = StreamHealth::TooSlow;
        s.download_bps = 1_258_291;
        s.needed_bps = Some(2_621_440);
        assert_eq!(
            health_note(&s, false).as_deref(),
            Some("too slow: 1.2 MiB/s, needs 2.5 MiB/s")
        );
        s.health = StreamHealth::Marginal;
        s.needed_bps = None;
        assert_eq!(
            health_note(&s, true).as_deref(),
            Some("\x1b[33mmarginal: 1.2 MiB/s\x1b[0m")
        );
        s.prebuffer = true;
        assert_eq!(stream_state(&s).0, "prebuffer");
    }

    #[test]
    fn prebuffer_text() {
        assert_eq!(percent(0, 0, false), 0);
        assert_eq!(percent(42, 100, false), 42);
        assert_eq!(percent(100, 100, false), 99, "100 only once ready");
        assert_eq!(percent(5, 100, true), 100);
        assert_eq!(
            prebuffer_line(None, 42, 3_250_586, 7_864_320, 1_258_291, Some(2_621_440)),
            "buffering 42% (3.1 MiB of 7.5 MiB, 1.2 MiB/s, needs 2.5 MiB/s)"
        );
        assert_eq!(
            prebuffer_line(None, 0, 0, 1_048_576, 0, None),
            "buffering 0% (0 B of 1.0 MiB, 0 B/s)"
        );
        assert_eq!(auto_label(false, Some(10.0)), None);
        assert_eq!(auto_label(true, Some(12.4)).as_deref(), Some("Auto: 12 s"));
        assert_eq!(auto_label(true, None).as_deref(), Some("Auto: measuring"));
        assert_eq!(
            prebuffer_line(
                Some("Auto: 12 s"),
                42,
                3_250_586,
                7_864_320,
                1_258_291,
                None
            ),
            "buffering 42% (Auto: 12 s, 3.1 MiB of 7.5 MiB, 1.2 MiB/s)"
        );
        assert_eq!(
            too_slow_line(1_258_291, Some(2_621_440)),
            "connection too slow for smooth playback (1.2 MiB/s, needs 2.5 MiB/s)"
        );
    }
}
