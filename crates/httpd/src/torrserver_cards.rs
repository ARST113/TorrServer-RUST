//! Bounded, compatibility-only Lampa card metadata. Never trust a client's
//! embedded TorrServer file list, and never persist its arbitrary card fields.

use axum::http::StatusCode;
use seedpipe_engine::MetaStore;
use seedpipe_wire::Id20;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use crate::problem::Problem;

const KEY: &str = "torrserver.cards.v1";
const MAX_ENTRIES: usize = 512;
const MAX_INPUT: usize = 32 * 1024;
const MAX_CARD: usize = 4096;
// JSON overhead, including the 40-digit hash, per card.
const MAX_STORED: usize = MAX_ENTRIES * (MAX_CARD + 128) + 32;
const BAD_CARD: Problem = Problem::new(
    StatusCode::BAD_REQUEST,
    "invalid-torrserver-card",
    "card data must be a JSON object no larger than 32 KiB",
);
const CARD_UNAVAILABLE: Problem = Problem::new(
    StatusCode::SERVICE_UNAVAILABLE,
    "torrserver-card-unavailable",
    "card metadata storage is unavailable; retry",
)
.with_retry_after("5");

#[derive(Clone, Default)]
pub(crate) struct Cards {
    store: Option<Arc<dyn MetaStore>>,
    inner: Arc<Mutex<CardsState>>,
}

#[derive(Default)]
struct CardsState {
    /// Loaded lazily; kept synchronized with the durable store by the worker
    /// lock, even if an HTTP caller disappears before a blocking write ends.
    saved: Option<Vec<Row>>,
    temporary: Vec<Row>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Row {
    hash: String,
    card: Value,
}

impl Cards {
    pub(crate) fn new(store: Option<Arc<dyn MetaStore>>) -> Self {
        Self {
            store,
            ..Self::default()
        }
    }

    /// Parse before adding a torrent, so malformed data does not create it.
    /// An absent or empty data string does not overwrite previous metadata.
    pub(crate) fn parse(data: Option<&str>) -> Result<Option<Value>, Problem> {
        let Some(raw) = data.filter(|d| !d.trim().is_empty()) else {
            return Ok(None);
        };
        if raw.len() > MAX_INPUT {
            return Err(BAD_CARD);
        }
        let value: Value = serde_json::from_str(raw).map_err(|_| BAD_CARD)?;
        let clean = clean_card(&value).ok_or(BAD_CARD)?;
        if clean.as_object().is_some_and(Map::is_empty) {
            return Ok(None);
        }
        if clean.to_string().len() > MAX_CARD {
            return Err(BAD_CARD);
        }
        Ok(Some(clean))
    }

    pub(crate) async fn put(
        &self,
        hash: Id20,
        data: Option<Value>,
        keep: bool,
    ) -> Result<(), Problem> {
        let cards = self.clone();
        let Some(card) = data else {
            return Ok(());
        };
        // Defensive: the persistence boundary filters again, regardless of
        // which caller made the Value.
        let clean = clean_card(&card).ok_or(BAD_CARD)?;
        if clean.to_string().len() > MAX_CARD {
            return Err(BAD_CARD);
        }
        if clean.as_object().is_some_and(Map::is_empty) {
            return Ok(());
        }
        let hash = hash.as_string();
        tokio::task::spawn_blocking(move || {
            let mut state = cards.inner.lock().map_err(|_| CARD_UNAVAILABLE)?;
            if keep {
                let mut next = cards.saved(&mut state)?.clone();
                upsert(
                    &mut next,
                    Row {
                        hash: hash.clone(),
                        card: clean,
                    },
                );
                cards.save(&next)?;
                state.saved = Some(next);
                state.temporary.retain(|row| row.hash != hash);
            } else {
                // An ephemeral add never writes or downgrades persisted data.
                upsert(&mut state.temporary, Row { hash, card: clean });
            }
            Ok(())
        })
        .await
        .map_err(|_| CARD_UNAVAILABLE)?
    }

    /// One snapshot for an entire list; callers receive only requested hashes.
    /// No arbitrary raw store keys or data from other APIs are exposed.
    pub(crate) async fn get(&self, hashes: Vec<Id20>) -> Result<HashMap<Id20, Value>, Problem> {
        let cards = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut state = cards.inner.lock().map_err(|_| CARD_UNAVAILABLE)?;
            cards.saved(&mut state)?;
            let mut found = HashMap::with_capacity(MAX_ENTRIES);
            // Iterating the bounded side tables avoids duplicate work for large libraries.
            let wanted: std::collections::HashSet<_> = hashes.into_iter().collect();
            if let Some(saved) = &state.saved {
                for row in saved {
                    if let Ok(hash) = row.hash.parse::<Id20>()
                        && wanted.contains(&hash)
                    {
                        found.insert(hash, row.card.clone());
                    }
                }
            }
            for row in &state.temporary {
                if let Ok(hash) = row.hash.parse::<Id20>()
                    && wanted.contains(&hash)
                {
                    found.insert(hash, row.card.clone());
                }
            }
            Ok(found)
        })
        .await
        .map_err(|_| CARD_UNAVAILABLE)?
    }

    pub(crate) async fn remove(&self, hash: Id20) -> Result<(), Problem> {
        let cards = self.clone();
        let hash = hash.as_string();
        tokio::task::spawn_blocking(move || {
            let mut state = cards.inner.lock().map_err(|_| CARD_UNAVAILABLE)?;
            let mut next = cards.saved(&mut state)?.clone();
            let before = next.len();
            next.retain(|row| row.hash != hash);
            if next.len() != before {
                cards.save(&next)?;
                state.saved = Some(next);
            }
            state.temporary.retain(|row| row.hash != hash);
            Ok(())
        })
        .await
        .map_err(|_| CARD_UNAVAILABLE)?
    }

    fn saved<'a>(&self, state: &'a mut CardsState) -> Result<&'a Vec<Row>, Problem> {
        if state.saved.is_none() {
            let mut rows: Vec<Row> = Vec::new();
            if let Some(store) = &self.store
                && let Some(data) = store.get_value(KEY).map_err(|_| CARD_UNAVAILABLE)?
            {
                if data.len() > MAX_STORED {
                    return Err(CARD_UNAVAILABLE);
                }
                rows = serde_json::from_slice(&data).map_err(|_| CARD_UNAVAILABLE)?;
                if rows.len() > MAX_ENTRIES {
                    return Err(CARD_UNAVAILABLE);
                }
                for row in &mut rows {
                    if row.hash.len() != 40 || row.hash.parse::<Id20>().is_err() {
                        return Err(CARD_UNAVAILABLE);
                    }
                    row.card = clean_card(&row.card).ok_or(CARD_UNAVAILABLE)?;
                    if row.card.to_string().len() > MAX_CARD {
                        return Err(CARD_UNAVAILABLE);
                    }
                }
            }
            state.saved = Some(rows);
        }
        state.saved.as_ref().ok_or(CARD_UNAVAILABLE)
    }

    fn save(&self, rows: &[Row]) -> Result<(), Problem> {
        if let Some(store) = &self.store {
            let data = serde_json::to_vec(rows).map_err(|_| CARD_UNAVAILABLE)?;
            if data.len() > MAX_STORED {
                return Err(CARD_UNAVAILABLE);
            }
            store.put_value(KEY, &data).map_err(|_| CARD_UNAVAILABLE)?;
        }
        Ok(())
    }
}

fn upsert(rows: &mut Vec<Row>, row: Row) {
    rows.retain(|entry| row.hash != entry.hash);
    if rows.len() == MAX_ENTRIES {
        rows.remove(0);
    }
    rows.push(row);
}

fn plain(s: &str, max: usize) -> bool {
    s.len() <= max && !s.chars().any(|c| c.is_control() || matches!(c, '<' | '>'))
}

fn safe_identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

fn safe_image(s: &str) -> bool {
    if !plain(s, 512) || s.contains(['?', '#', '\\', '&', '"', '\'', '%']) {
        return false;
    }
    // TMDB poster path or a recognized public TMDB image. Unknown hosts may
    // embed user/API secrets in path segments, even without query parameters.
    let path = if s.starts_with('/') && !s.starts_with("//") {
        s
    } else if let Some(path) = s.strip_prefix("https://image.tmdb.org/t/p/") {
        path
    } else {
        return false;
    };
    path.bytes()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'/' | b'.' | b'-' | b'_'))
        && !path.split('/').any(|p| p == ".." || p == ".")
}

fn clean_card(raw: &Value) -> Option<Value> {
    let source = raw.as_object()?;
    let mut out = Map::new();
    if let Some(Value::Bool(v)) = source.get("lampa") {
        out.insert("lampa".to_owned(), Value::Bool(*v));
    }
    if let Some(movie) = source.get("movie").and_then(Value::as_object) {
        let mut clean = Map::new();
        for (field, value) in movie {
            let keep = match field.as_str() {
                "title" | "name" | "original_title" | "original_name" => {
                    value.as_str().is_some_and(|s| plain(s, 512))
                }
                "release_date" | "first_air_date" => value.as_str().is_some_and(|s| {
                    s.len() <= 10 && s.bytes().all(|c| c.is_ascii_digit() || c == b'-')
                }),
                "id" | "kinopoisk_id" | "imdb_id" | "source" | "original_language" => {
                    value.is_u64() || value.as_str().is_some_and(safe_identifier)
                }
                "poster_path" | "backdrop_path" | "poster" | "img" => {
                    value.as_str().is_some_and(safe_image)
                }
                "runtime" | "number_of_episodes" | "number_of_seasons" | "vote_count" => {
                    value.is_u64()
                }
                "vote_average" | "imdb_rating" | "kp_rating" | "popularity" => value.is_number(),
                // No overview, arbitrary nested data, HTML, output URLs with tokens,
                // or externally supplied file lists are part of this store.
                _ => false,
            };
            if keep {
                clean.insert(field.clone(), value.clone());
            }
        }
        if !clean.is_empty() {
            out.insert("movie".to_owned(), Value::Object(clean));
        }
    }
    Some(Value::Object(out))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use seedpipe_engine::MemStore;
    use serde_json::json;

    fn hash(n: u16) -> Id20 {
        format!("{n:040x}").parse().unwrap()
    }

    #[test]
    fn filters_untrusted_card_and_file_lists() {
        let data = r#"{"lampa":true,"movie":{"id":12,"title":"Movie","original_name":"Name","release_date":"2020-01-02","poster_path":"/test.jpg","poster":"https://image.tmdb.org/t/p/w300/foo.jpg?token=hidden","img":"javascript:bad","backdrop_path":"//untrusted/path","source":"tmdb","secret":"abc","overview":"secret"},"TorrServer":{"Files":[{"id":90}]},"auth":"do-not-store"}"#;
        let safe = Cards::parse(Some(data)).unwrap().unwrap();
        assert_eq!(
            safe,
            json!({"lampa":true,"movie":{"id":12,"title":"Movie","original_name":"Name","release_date":"2020-01-02","poster_path":"/test.jpg","source":"tmdb"}})
        );
        assert_eq!(Cards::parse(None).unwrap(), None);
        assert_eq!(Cards::parse(Some("")).unwrap(), None);
        assert!(Cards::parse(Some("[]")).is_err());
        assert!(Cards::parse(Some(&"a".repeat(MAX_INPUT + 1))).is_err());
    }

    #[tokio::test]
    async fn stored_and_temporary_metadata_are_separate_and_remove_is_durable() {
        let store = Arc::new(MemStore::default());
        let cards = Cards::new(Some(store.clone()));
        let raw = json!({"lampa":true,"movie":{"id":12}});
        cards.put(hash(1), Some(raw.clone()), true).await.unwrap();
        cards.put(hash(2), Some(raw.clone()), false).await.unwrap();
        // Empty data does not erase the existing metadata.
        cards.put(hash(1), None, true).await.unwrap();
        let before = cards.get(vec![hash(1), hash(2), hash(3)]).await.unwrap();
        assert_eq!(before.get(&hash(1)), Some(&raw));
        assert_eq!(before.get(&hash(2)), Some(&raw));
        assert!(!before.contains_key(&hash(3)));
        let new_cards = Cards::new(Some(store.clone()));
        assert_eq!(
            new_cards.get(vec![hash(1), hash(2)]).await.unwrap(),
            HashMap::from([(hash(1), raw)])
        );
        new_cards.remove(hash(1)).await.unwrap();
        assert!(
            Cards::new(Some(store))
                .get(vec![hash(1)])
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn caps_ephemeral_history() {
        let cards = Cards::default();
        for n in 0..=MAX_ENTRIES as u16 {
            cards
                .put(hash(n), Some(json!({"lampa":true,"movie":{"id":n}})), false)
                .await
                .unwrap();
        }
        let found = cards
            .get((0..=MAX_ENTRIES as u16).map(hash).collect())
            .await
            .unwrap();
        assert_eq!(found.len(), MAX_ENTRIES);
        assert!(!found.contains_key(&hash(0)));
    }
}
