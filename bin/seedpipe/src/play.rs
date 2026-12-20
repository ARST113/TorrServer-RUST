//! `seedpipe play`: pick a registered torrent and file, resume where it
//! stopped, and hand a playback URL to a player.

use seedpipe_engine::Id20;

use crate::daemon::{Failure, FileRow, Remote, Warm, clock};

/// An estimated resume time starts this much earlier, as the web console's
/// Resume does: the byte offset only says roughly where the player was.
const ESTIMATE_REWIND_MS: u64 = 10_000;

/// What `seedpipe play` was asked for.
pub(crate) struct Play {
    pub(crate) torrent: String,
    pub(crate) file: Option<String>,
    /// Add the source without keeping it.
    pub(crate) temporary: bool,
    pub(crate) start_over: bool,
    pub(crate) exec: Option<String>,
    pub(crate) ttl: Option<u64>,
    pub(crate) base_url: Option<reqwest::Url>,
    pub(crate) prebuffer: seedpipe_engine::BufferAsk,
}

/// Where playback starts: a time for the player and a byte offset to buffer from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Start {
    pub(crate) ms: Option<u64>,
    pub(crate) bytes: u64,
}

/// Where `f` resumes: the reported or estimated time (an estimate a little
/// earlier), and the byte offset noted with the mark (else the time scaled by
/// the duration). The start when the file did not stop part-way.
pub(crate) fn resume_start(f: &FileRow) -> Start {
    if !f.in_progress() {
        return Start::default();
    }
    let ms = f.resume_position_ms.filter(|&ms| ms > 0).map(|ms| {
        if f.resume_estimated {
            ms.saturating_sub(ESTIMATE_REWIND_MS)
        } else {
            ms
        }
    });
    let bytes = match (f.resume_offset, ms, f.duration_ms) {
        (Some(offset), ..) if offset > 0 => offset,
        (_, Some(at), Some(total)) if total > 0 => {
            (u128::from(f.bytes) * u128::from(at.min(total)) / u128::from(total)) as u64
        }
        _ => 0,
    };
    Start { ms, bytes }
}

/// Which of `files` to play (see [`crate::select::pick_file`]) and where:
/// its resume point, or its beginning with `start_over`. The file is the same
/// either way.
fn choose(
    files: &[FileRow],
    sel: Option<&str>,
    start_over: bool,
) -> Result<(usize, Start), String> {
    let at = crate::select::pick_file(files, sel)?;
    let start = if start_over {
        Start::default()
    } else {
        resume_start(&files[at])
    };
    Ok((at, start))
}

/// How a player that is not given `{start}` is told where to begin, by the
/// program's file name.
fn start_option(program: &str, secs: u64) -> Option<Vec<String>> {
    // Either separator: a Windows path names its player with backslashes.
    let name = program
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(program)
        .to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    Some(match name {
        "mpv" | "mpv.com" => vec![format!("--start={secs}")],
        "vlc" | "cvlc" => vec![format!("--start-time={secs}")],
        "iina" | "iina-cli" => vec![format!("--mpv-start={secs}")],
        "mplayer" => vec!["-ss".to_owned(), secs.to_string()],
        _ => return None,
    })
}

/// The player command's program and arguments: `{url}` and `{start}` (whole
/// seconds) substituted; without `{start}`, a known player (mpv, VLC, IINA,
/// MPlayer) gets its own start option after the program. The flag says
/// whether the player was told where to start.
pub(crate) fn player_argv(
    cmd: &str,
    url: &str,
    start_secs: u64,
    posix: bool,
) -> Result<(Vec<String>, bool), String> {
    let placeholder = cmd.contains("{start}");
    let mut argv: Vec<String> = crate::exec_argv(cmd, url, posix)?
        .into_iter()
        .map(|word| word.replace("{start}", &start_secs.to_string()))
        .collect();
    if placeholder || start_secs == 0 {
        return Ok((argv, true));
    }
    match start_option(&argv[0], start_secs) {
        Some(option) => {
            argv.splice(1..1, option);
            Ok((argv, true))
        }
        None => Ok((argv, false)),
    }
}

impl Remote {
    /// Register a source given to `play` (a magnet, file, URL or stdin; a
    /// torrent already registered is kept as it is) and return its hash. With
    /// `temporary` a new one is not kept.
    async fn add_for_play(&self, source: &str, temporary: bool) -> Result<Id20, Failure> {
        #[derive(serde::Deserialize)]
        struct Added {
            info_hash: String,
            name: String,
        }
        let body = self
            .register(source, crate::daemon::no_details(), temporary)
            .await?;
        let added: Added = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        if !self.quiet() {
            eprintln!("added {} ({})", added.name, added.info_hash);
        }
        Ok(added.info_hash.parse().map_err(|_| {
            format!(
                "the daemon returned an invalid info hash {}",
                added.info_hash
            )
        })?)
    }

    /// `seedpipe play`.
    pub(crate) async fn play(&self, play: Play) -> Result<(), Failure> {
        if let Some(cmd) = &play.exec {
            player_argv(cmd, "", 0, crate::POSIX_WORDS)?;
        }
        // An info hash names a registered torrent, or with --temporary one to add.
        let source = crate::source::is_source(&play.torrent)
            || (play.temporary && crate::source::info_hash(&play.torrent).is_some());
        let hash = if source {
            self.add_for_play(&play.torrent, play.temporary).await?
        } else if play.temporary {
            return Err(
                "--temporary needs a source to add: a magnet, an info hash, a .torrent file or URL, or -".into(),
            );
        } else {
            self.resolve(&play.torrent, crate::select::Naming::Loose)
                .await?
        };
        let files = self.file_rows(hash).await?;
        let (at, start) = choose(&files, play.file.as_deref(), play.start_over)?;
        let file = &files[at];
        let path = file.path.join("/");
        if !self.quiet() {
            let from = match start {
                Start { ms: Some(ms), .. } => format!("resuming at {}", clock(ms)),
                Start { bytes, .. } if bytes > 0 && file.bytes > 0 => format!(
                    "resuming about {}% in",
                    u128::from(bytes) * 100 / u128::from(file.bytes)
                ),
                _ => "from the start".to_owned(),
            };
            eprintln!(
                "file {} ({path}, {}); {from}",
                file.index,
                crate::units::size(file.bytes)
            );
        }
        let warm = Warm {
            ask: play.prebuffer,
            start_bytes: start.bytes,
            progress: !self.quiet(),
            fallback: "playing without it",
        };
        let index = u32::try_from(file.index).map_err(|_| "file index out of range".to_owned())?;
        let url = self
            .playback_url(hash, Some(index), play.ttl, play.base_url.as_ref(), warm)
            .await?;
        let secs = start.ms.map_or(0, |ms| ms / 1000);
        let Some(cmd) = play.exec else {
            println!("{url}");
            if secs > 0 && !self.quiet() {
                eprintln!(
                    "start the player at {secs} s, e.g. mpv --start={secs} URL (or pass --exec)"
                );
            }
            return Ok(());
        };
        let (argv, told) = player_argv(&cmd, url.as_str(), secs, crate::POSIX_WORDS)?;
        if !told && !self.quiet() {
            eprintln!(
                "this player is not told where to start; add {{start}} to --exec for {secs} s, e.g. 'mpv --start={{start}} {{url}}'"
            );
        }
        let (program, args) = argv.split_first().ok_or("empty --exec command")?;
        let player = tokio::process::Command::new(program).args(args).status();
        let status = if play.temporary {
            tokio::select! {
                status = player => status,
                never = self.hold(hash) => match never {},
            }
        } else {
            player.await
        };
        let status = status.map_err(|e| format!("cannot run {program}: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("the player exited with {status}").into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(bytes: u64) -> FileRow {
        FileRow {
            index: 0,
            path: vec!["a.mkv".to_owned()],
            bytes,
            resume_offset: None,
            resume_position_ms: None,
            resume_estimated: false,
            resume_finished: false,
            resume_in_progress: None,
            watched: false,
            resume_at: None,
            duration_ms: None,
        }
    }

    #[test]
    fn resumes_at_the_mark_rewinding_an_estimate() {
        assert_eq!(resume_start(&file(1000)), Start::default(), "no mark");
        let mut f = file(1000);
        f.resume_offset = Some(400);
        f.resume_position_ms = Some(1_800_000);
        f.resume_in_progress = Some(true);
        assert_eq!(
            resume_start(&f),
            Start {
                ms: Some(1_800_000),
                bytes: 400
            }
        );
        f.resume_estimated = true;
        assert_eq!(resume_start(&f).ms, Some(1_790_000));
        f.resume_offset = Some(0);
        f.duration_ms = Some(3_600_000);
        assert_eq!(
            resume_start(&f).bytes,
            497,
            "the time scaled by the duration"
        );
        f.resume_in_progress = Some(false);
        assert_eq!(
            resume_start(&f),
            Start::default(),
            "finished or barely started"
        );
        let mut bytes_only = file(1000);
        bytes_only.resume_offset = Some(300);
        assert_eq!(
            resume_start(&bytes_only),
            Start {
                ms: None,
                bytes: 300
            },
            "an older server"
        );
    }

    #[test]
    fn start_over_plays_the_same_file_from_its_beginning() {
        let mut files: Vec<FileRow> = ["Show/E01.mkv", "Show/E02.mkv", "Show/E03.mkv"]
            .iter()
            .enumerate()
            .map(|(index, path)| FileRow {
                index,
                path: path.split('/').map(str::to_owned).collect(),
                ..file(1000)
            })
            .collect();
        files[0].resume_finished = true;
        files[0].resume_at = Some(100);
        files[2].resume_in_progress = Some(true);
        files[2].resume_offset = Some(400);
        files[2].resume_at = Some(50);
        assert_eq!(
            choose(&files, None, false),
            Ok((
                2,
                Start {
                    ms: None,
                    bytes: 400
                }
            ))
        );
        assert_eq!(choose(&files, None, true), Ok((2, Start::default())));
        assert_eq!(choose(&files, Some("E01"), true), Ok((0, Start::default())));
    }

    #[test]
    fn known_players_get_their_start_option() {
        let url = "http://h/stream/x";
        let argv =
            |cmd: &str, secs| player_argv(cmd, url, secs, true).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            argv("mpv --fs", 754),
            (
                vec![
                    "mpv".into(),
                    "--start=754".into(),
                    "--fs".into(),
                    url.into()
                ],
                true
            )
        );
        assert_eq!(
            argv("/usr/bin/vlc {url}", 60).0,
            ["/usr/bin/vlc", "--start-time=60", url]
        );
        assert_eq!(argv("mplayer", 5).0, ["mplayer", "-ss", "5", url]);
        assert_eq!(
            argv("player --at={start} {url}", 42),
            (vec!["player".into(), "--at=42".into(), url.into()], true)
        );
        assert_eq!(
            argv("open -a IINA", 42),
            (
                vec!["open".into(), "-a".into(), "IINA".into(), url.into()],
                false
            )
        );
        assert!(argv("open -a IINA", 0).1, "nothing to tell at the start");
        assert_eq!(
            player_argv(r#""C:\Tools\MPV.EXE" {url}"#, url, 9, false).map(|a| a.0),
            Ok(vec![
                r"C:\Tools\MPV.EXE".to_owned(),
                "--start=9".to_owned(),
                url.to_owned()
            ])
        );
        assert!(player_argv(" ", url, 0, true).is_err());
    }
}
