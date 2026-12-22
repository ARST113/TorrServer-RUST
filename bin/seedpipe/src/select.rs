//! Naming a registered torrent by info hash, hash prefix or title, and picking
//! one of its files, for the daemon client commands.

use seedpipe_engine::Id20;
use seedpipe_httpd::{TorrentFile, fold, search_matches, start_file};

use crate::daemon::{Failure, FileRow, Remote, TORRENTS};

/// Shortest hexadecimal string taken as an info-hash prefix.
const MIN_PREFIX: usize = 4;

/// How many candidates an ambiguity error lists.
const LISTED: usize = 10;

/// One entry of `GET /api/v1/torrents`, as far as matching needs it.
#[derive(serde::Deserialize)]
pub(crate) struct Candidate {
    pub(crate) info_hash: String,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) original_title: Option<String>,
}

impl Candidate {
    fn label(&self) -> &str {
        self.title
            .as_deref()
            .filter(|t| !t.is_empty())
            .unwrap_or(&self.name)
    }

    fn names(&self) -> impl Iterator<Item = &str> {
        [
            Some(self.name.as_str()),
            self.title.as_deref(),
            self.original_title.as_deref(),
        ]
        .into_iter()
        .flatten()
        .filter(|n| !n.is_empty())
    }
}

/// How loosely a query may name a torrent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Naming {
    /// A hash prefix, an exact name or title, else a part of one.
    Loose,
    /// A hash prefix or an exact name or title only, for commands that remove
    /// or change a torrent: a stale prefix or a stray word must not fall
    /// through to some other torrent whose title happens to contain it.
    Exact,
}

/// Which of `list` `query` names: a unique info-hash prefix (at least
/// [`MIN_PREFIX`] hex digits), else the one torrent whose name or title equals
/// it (ignoring case), else, for [`Naming::Loose`], the one it finds as the
/// server's `?q=` does (every word, ignoring case, accents and separators:
/// [`seedpipe_httpd::fold`]).
/// With [`Naming::Exact`] the prefix and exact-name matches are taken
/// together and must be one torrent.
pub(crate) fn pick_torrent<'a>(
    query: &str,
    list: &'a [Candidate],
    naming: Naming,
) -> Result<&'a Candidate, String> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Err("name a torrent: an info hash, a prefix of one, or part of its title".into());
    }
    let unique = |hits: Vec<&'a Candidate>| -> Option<Result<&'a Candidate, String>> {
        match hits.as_slice() {
            [] => None,
            [one] => Some(Ok(*one)),
            many => Some(Err(ambiguous_torrent(query, many))),
        }
    };
    let prefix: Vec<&Candidate> =
        if q.len() >= MIN_PREFIX && q.bytes().all(|b| b.is_ascii_hexdigit()) {
            list.iter()
                .filter(|c| c.info_hash.to_lowercase().starts_with(&q))
                .collect()
        } else {
            Vec::new()
        };
    let exact = list
        .iter()
        .filter(|c| c.names().any(|n| n.to_lowercase() == q));
    let words = fold(&q);
    let part = || {
        list.iter()
            .filter(|c| {
                !words.is_empty()
                    && search_matches(&fold(&c.names().collect::<Vec<_>>().join(" ")), &words)
            })
            .collect::<Vec<_>>()
    };
    if naming == Naming::Exact {
        let mut hits = prefix;
        for c in exact {
            if !hits.iter().any(|h| std::ptr::eq(*h, c)) {
                hits.push(c);
            }
        }
        return unique(hits).unwrap_or_else(|| Err(no_exact_match(query, &part())));
    }
    if let Some(found) = unique(prefix) {
        return found;
    }
    if let Some(found) = unique(exact.collect()) {
        return found;
    }
    unique(part()).unwrap_or_else(|| {
        Err(format!(
            "no registered torrent matches \"{query}\" (see `seedpipe ls`)"
        ))
    })
}

/// No torrent has `query` as a hash prefix or as its whole name; `near` are
/// those it finds as a search.
fn no_exact_match(query: &str, near: &[&Candidate]) -> String {
    let mut out = format!(
        "no registered torrent matches \"{query}\" as a whole name or title, or as the start of an info hash"
    );
    if near.is_empty() {
        out.push_str(" (see `seedpipe ls`)");
        return out;
    }
    out.push_str("; give the whole name or the info hash of one of these:");
    for c in near.iter().take(LISTED) {
        out.push_str(&format!("\n  {}  {}", c.info_hash, c.label()));
    }
    if near.len() > LISTED {
        out.push_str(&format!("\n  ... and {} more", near.len() - LISTED));
    }
    out
}

fn ambiguous_torrent(query: &str, hits: &[&Candidate]) -> String {
    let mut out = format!(
        "\"{query}\" matches {} torrents; use more of the name or the info hash:",
        hits.len()
    );
    for c in hits.iter().take(LISTED) {
        out.push_str(&format!("\n  {}  {}", c.info_hash, c.label()));
    }
    if hits.len() > LISTED {
        out.push_str(&format!("\n  ... and {} more", hits.len() - LISTED));
    }
    out
}

impl Remote {
    /// The info hash `query` names: a full hash (hex or base32, either case)
    /// as it is, otherwise matched against the daemon's list (see
    /// [`pick_torrent`]).
    pub(crate) async fn resolve(&self, query: &str, naming: Naming) -> Result<Id20, Failure> {
        if let Some(hash) = crate::source::info_hash(query) {
            return Ok(hash);
        }
        // The server's search folds the same fields the same way (and finds
        // info hashes too), so it returns every candidate this can pick.
        let request = self
            .request(reqwest::Method::GET, TORRENTS)?
            .query(&[("q", query.trim())]);
        let list: Vec<Candidate> =
            serde_json::from_str(&self.send(request).await?).map_err(|e| e.to_string())?;
        let found = pick_torrent(query, &list, naming)?;
        Ok(found
            .info_hash
            .parse()
            .map_err(|_| format!("the daemon listed an invalid info hash {}", found.info_hash))?)
    }

    /// `GET /api/v1/torrents/{ih}/files`.
    pub(crate) async fn file_rows(&self, hash: Id20) -> Result<Vec<FileRow>, Failure> {
        let path = format!("{TORRENTS}/{}/files", hash.as_string());
        let body = self
            .send(self.request(reqwest::Method::GET, &path)?)
            .await?;
        Ok(serde_json::from_str(&body).map_err(|e| e.to_string())?)
    }
}

fn is_media(f: &FileRow) -> bool {
    f.path.last().is_some_and(|n| seedpipe_httpd::is_media(n))
}

/// Which of `files` to play (a position in it). `sel` is a file index or a
/// unique, case-insensitive part of the path (media files first). Without it,
/// [`seedpipe_httpd::start_file`], as the API, the web console and the TV app:
/// the file that stopped part-way most recently; else the one after the last
/// watched to the end, in episode order; else the first episode or the main
/// feature; else the largest file. `play --start-over`
/// picks the same file and only drops its resume point.
pub(crate) fn pick_file(files: &[FileRow], sel: Option<&str>) -> Result<usize, String> {
    if files.is_empty() {
        return Err("the torrent has no files".into());
    }
    if let Some(sel) = sel {
        return match_file(files, sel);
    }
    let paths: Vec<String> = files.iter().map(|f| f.path.join("/")).collect();
    let view: Vec<TorrentFile<'_>> = files
        .iter()
        .zip(&paths)
        .map(|(f, path)| TorrentFile {
            path,
            len: f.bytes,
            padding: false,
            watched: f.watched || f.resume_finished,
            stopped_at: f.in_progress().then(|| f.resume_at.unwrap_or(0)),
        })
        .collect();
    Ok(start_file(&view).unwrap_or(0))
}

/// A file index, or a case-insensitive part of the path (media files first).
fn match_file(files: &[FileRow], sel: &str) -> Result<usize, String> {
    if let Ok(index) = sel.trim().parse::<usize>() {
        return files
            .iter()
            .position(|f| f.index == index)
            .ok_or_else(|| format!("no file {index} (see `seedpipe files`)"));
    }
    let needle = sel.to_lowercase();
    let hits = |media: bool| -> Vec<usize> {
        (0..files.len())
            .filter(|&i| !media || is_media(&files[i]))
            .filter(|&i| files[i].path.join("/").to_lowercase().contains(&needle))
            .collect()
    };
    let mut found = hits(true);
    if found.is_empty() {
        found = hits(false);
    }
    match found.as_slice() {
        [one] => Ok(*one),
        [] => Err(format!("no file matches \"{sel}\" (see `seedpipe files`)")),
        many => {
            let list: Vec<String> = many
                .iter()
                .take(LISTED)
                .map(|&i| format!("  [file {}] {}", files[i].index, files[i].path.join("/")))
                .collect();
            Err(format!(
                "\"{sel}\" matches several files; be more specific or use the index:\n{}",
                list.join("\n")
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(hash: &str, name: &str, title: Option<&str>) -> Candidate {
        Candidate {
            info_hash: hash.to_owned(),
            name: name.to_owned(),
            title: title.map(str::to_owned),
            original_title: None,
        }
    }

    #[test]
    fn torrents_by_prefix_exact_name_or_part() {
        let list = [
            candidate(
                &format!("ab12{}", "0".repeat(36)),
                "Show.S01.1080p",
                Some("The Show"),
            ),
            candidate(&format!("ab34{}", "0".repeat(36)), "Film.2020", None),
            candidate(
                &format!("cd56{}", "0".repeat(36)),
                "Show.S01.Extras",
                Some("The Show extras"),
            ),
        ];
        let pick = |q: &str| pick_torrent(q, &list, Naming::Loose).map(|c| c.name.clone());
        assert_eq!(pick("ab12").as_deref(), Ok("Show.S01.1080p"));
        assert_eq!(
            pick("AB34").as_deref(),
            Ok("Film.2020"),
            "prefixes ignore case"
        );
        assert!(
            pick("ab").is_err_and(|e| e.contains("no registered torrent")),
            "too short for a prefix"
        );
        assert!(pick("ab").is_err());
        assert_eq!(pick("film").as_deref(), Ok("Film.2020"));
        assert_eq!(
            pick("the show").as_deref(),
            Ok("Show.S01.1080p"),
            "an exact title wins"
        );
        let many = pick("show").unwrap_err();
        assert!(
            many.contains("matches 2 torrents") && many.contains("ab12") && many.contains("cd56"),
            "{many}"
        );
        assert!(pick("nothing").is_err_and(|e| e.contains("seedpipe ls")));
        assert!(pick("  ").is_err());
        assert!(pick(" - ").is_err_and(|e| e.contains("seedpipe ls")));
        let films = [
            candidate(&"1".repeat(40), "The.Matrix.1999.1080p", None),
            candidate(&"2".repeat(40), "Amélie.2001", Some("Le Fabuleux Destin")),
        ];
        let pick = |q: &str| pick_torrent(q, &films, Naming::Loose).map(|c| c.name.clone());
        assert_eq!(
            pick("the matrix").as_deref(),
            Ok("The.Matrix.1999.1080p"),
            "words, as the server's search finds it"
        );
        assert_eq!(pick("1999 MATRIX").as_deref(), Ok("The.Matrix.1999.1080p"));
        assert_eq!(pick("amelie destin").as_deref(), Ok("Amélie.2001"));
        let ambiguous = [
            candidate(&"ab".repeat(20), "x", None),
            candidate(&format!("abab{}", "1".repeat(36)), "y", None),
        ];
        assert!(
            pick_torrent("abab", &ambiguous, Naming::Loose).is_err_and(|e| e.contains("matches 2"))
        );
    }

    #[test]
    fn exact_naming_never_falls_back_to_part_of_a_title() {
        let list = [
            candidate(
                &format!("9a1f{}", "0".repeat(36)),
                "Cafe Society (2016)",
                None,
            ),
            candidate(
                &format!("ab34{}", "0".repeat(36)),
                "Film.2020",
                Some("Film"),
            ),
        ];
        let pick = |q: &str| pick_torrent(q, &list, Naming::Exact).map(|c| c.name.clone());
        let stale = pick("cafe").unwrap_err();
        assert!(
            stale.contains("no registered torrent matches") && stale.contains("9a1f"),
            "a prefix that matches no hash lists the near names instead: {stale}"
        );
        assert_eq!(
            pick_torrent("cafe", &list, Naming::Loose).map(|c| c.name.as_str()),
            Ok("Cafe Society (2016)"),
            "play and the other read-only commands still take a part"
        );
        assert!(pick("film.20").is_err(), "part of a name");
        assert_eq!(pick("FILM").as_deref(), Ok("Film.2020"), "a whole title");
        assert_eq!(
            pick("cafe society (2016)").as_deref(),
            Ok("Cafe Society (2016)")
        );
        assert_eq!(
            pick("9a1f").as_deref(),
            Ok("Cafe Society (2016)"),
            "a prefix"
        );
        let clash = [
            candidate(&format!("beef{}", "0".repeat(36)), "x", None),
            candidate(&format!("1234{}", "0".repeat(36)), "beef", None),
        ];
        assert!(
            pick_torrent("beef", &clash, Naming::Exact).is_err_and(|e| e.contains("matches 2")),
            "a prefix of one and the name of another"
        );
        assert!(pick("nothing").is_err_and(|e| e.contains("seedpipe ls")));
    }

    fn row(index: usize, path: &str, bytes: u64) -> FileRow {
        FileRow {
            index,
            path: path.split('/').map(str::to_owned).collect(),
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
    fn files_by_index_name_or_default() {
        let files = [
            row(0, "Show/E02.mkv", 1000),
            row(1, "Show/E01.mkv", 900),
            row(3, "Show/E10.mkv", 950),
            row(4, "Show/notes.nfo", 10),
        ];
        assert_eq!(
            pick_file(&files, Some("3")),
            Ok(2),
            "by index, not position"
        );
        assert!(
            pick_file(&files, Some("2")).is_err(),
            "index 2 is padding or absent"
        );
        assert_eq!(pick_file(&files, Some("e10")), Ok(2));
        assert_eq!(pick_file(&files, Some("nfo")), Ok(3), "non-media by name");
        assert!(pick_file(&files, Some("E0")).is_err_and(|e| e.contains("several")));
        assert_eq!(pick_file(&files, None), Ok(1), "the first episode");
        let movie = [
            row(0, "sample.mkv", 50),
            row(1, "Movie.mkv", 5000),
            row(2, "Movie.srt", 9000),
        ];
        assert_eq!(pick_file(&movie, None), Ok(1), "the largest media file");
        let docs = [row(0, "a.txt", 5), row(1, "b.pdf", 50)];
        assert_eq!(
            pick_file(&docs, None),
            Ok(1),
            "the largest file without media"
        );
    }

    #[test]
    fn default_continues_where_watching_stopped() {
        let mut files = vec![
            row(0, "Show/E01.mkv", 1000),
            row(1, "Show/E02.mkv", 1000),
            row(2, "Show/E03.mkv", 1000),
        ];
        files[0].resume_finished = true;
        files[0].resume_at = Some(100);
        assert_eq!(
            pick_file(&files, None),
            Ok(1),
            "the episode after the finished one"
        );
        files[2].resume_in_progress = Some(true);
        files[2].resume_offset = Some(400);
        files[2].resume_at = Some(50);
        assert_eq!(
            pick_file(&files, None),
            Ok(2),
            "a file stopped part-way comes first"
        );
    }

    /// A player that reports the end, or "mark watched", leaves the watched
    /// flag and no resume mark.
    #[test]
    fn default_goes_on_from_a_watched_file_without_a_mark() {
        let mut files = vec![
            row(0, "Show/E01.mkv", 1000),
            row(1, "Show/E02.mkv", 1000),
            row(2, "Show/E10.mkv", 1000),
        ];
        files[0].watched = true;
        assert_eq!(pick_file(&files, None), Ok(1));
        files[1].watched = true;
        // The first one again since, by its mark: still on with the last watched.
        files[0].resume_finished = true;
        files[0].resume_at = Some(900);
        assert_eq!(
            pick_file(&files, None),
            Ok(2),
            "in episode order, not by time"
        );
        files[2].watched = true;
        assert_eq!(
            pick_file(&files, None),
            Ok(0),
            "all watched: from the first"
        );
        // Watching the first one again: it resumes.
        files[0].resume_finished = false;
        files[0].resume_in_progress = Some(true);
        assert_eq!(pick_file(&files, None), Ok(0));
        let mut film = vec![row(0, "Film.mkv", 5000), row(1, "sample.mkv", 50)];
        film[0].watched = true;
        assert_eq!(pick_file(&film, None), Ok(0), "not its sample");
    }
}
