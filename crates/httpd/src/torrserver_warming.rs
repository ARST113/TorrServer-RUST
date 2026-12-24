//! Own the compatibility client's prebuffers without moving or cancelling the
//! native API's shared warmups. Only small reader IDs and weak instance identities
//! are retained, never torrent handles or payloads.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::http::StatusCode;
use seedpipe_engine::{BufferAsk, Engine, EngineError, TorrentInstance};
use seedpipe_types::{FileIdx, ReaderId};
use seedpipe_wire::Id20;
use tokio::sync::Mutex as AsyncMutex;

use crate::{api, problem::Problem};

const CAPACITY: usize = 512;
const COMPAT_WARMUPS_FULL: Problem = Problem::new(
    StatusCode::SERVICE_UNAVAILABLE,
    "compat-warmups-full",
    "compatibility prebuffer registrations are busy; retry",
)
.with_retry_after("5");

type Key = (Id20, u32);
type Slots = HashMap<Key, Arc<AsyncMutex<Slot>>>;

#[derive(Clone, Default)]
pub(crate) struct Warmups(Arc<Mutex<Slots>>);

struct Registration {
    instance: TorrentInstance,
    id: ReaderId,
}

struct Slot {
    owner: Option<Registration>,
    used: Instant,
}

impl Warmups {
    fn slot(
        &self,
        key: Key,
        start: bool,
        lease: Duration,
    ) -> Result<Arc<AsyncMutex<Slot>>, Problem> {
        let mut slots = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = slots.get(&key) {
            return Ok(slot.clone());
        }
        if !start {
            return Err(api::PREBUFFER_NOT_FOUND);
        }
        if slots.len() >= CAPACITY {
            // Evict only unused registrations with no other owner or waiter.
            // A lease-expired engine session is cleaned up by its own actor.
            // Leave any currently-polled registration alone.
            let expired = lease.saturating_add(Duration::from_secs(5));
            let stale = slots.iter().find_map(|(&k, slot)| {
                if Arc::strong_count(slot) != 1 {
                    return None;
                }
                let s = slot.try_lock().ok()?;
                (s.owner.is_none() || s.used.elapsed() > expired).then_some(k)
            });
            let Some(stale) = stale else {
                return Err(COMPAT_WARMUPS_FULL);
            };
            slots.remove(&stale);
        }
        let slot = Arc::new(AsyncMutex::new(Slot {
            owner: None,
            used: Instant::now(),
        }));
        slots.insert(key, slot.clone());
        Ok(slot)
    }

    /// The fixed compatibility warmup starts at zero; a repeated preload
    /// request for the same file refreshes its own session rather than creating
    /// another. The per-file lock is held during load, but the registry lock is
    /// never held across an await (different files can progress independently).
    pub(crate) async fn progress(
        &self,
        engine: &Engine,
        h: Id20,
        idx: u32,
        start: bool,
    ) -> Result<api::Prebuffer, Problem> {
        let entry = engine.entry(&h).ok_or(api::NOT_FOUND)?;
        if entry.file(idx).is_none_or(|f| f.padding) {
            return Err(api::FILE_NOT_FOUND);
        }
        let file = FileIdx(idx);
        let slot = self.slot((h, idx), start, engine.config().prebuffer_lease)?;
        let mut slot = slot.lock().await;

        // Reader IDs restart per loaded torrent. Always operate on the exact
        // live instance that created this session, even on a remove/re-add race.
        if let Some(reg) = &slot.owner
            && let Some(t) = engine.get(&h)
            && reg.instance.matches(&t)
        {
            if t.failure().is_some() {
                return Err(api::TORRENT_FAILED);
            }
            if let Some(status) = t.prebuffer_session_status(reg.id, file) {
                slot.used = Instant::now();
                return Ok(status.into());
            }
        }
        slot.owner = None;

        if !start {
            return Err(api::PREBUFFER_NOT_FOUND);
        }
        let torrent = match tokio::time::timeout(crate::LOAD_TIMEOUT, engine.torrent(&h)).await {
            Ok(Ok(t)) => t,
            Ok(Err(EngineError::NotFound)) => return Err(api::NOT_FOUND),
            Ok(Err(EngineError::PieceTooLarge { .. })) => return Err(api::PIECE_TOO_LARGE),
            _ => return Err(api::TORRENT_UNAVAILABLE),
        };
        // Creation on this exact handle, without the API helper's implicit
        // reload, keeps the identity and ID atomic from the adapter's view.
        // On concurrent unload, fail the request honestly and let it retry.
        let status = torrent
            .prebuffer_session(file, 0, BufferAsk::Auto)
            .map_err(|error| match error {
                EngineError::Busy => api::PREBUFFER_SESSIONS_FULL,
                EngineError::NoSuchFile => api::FILE_NOT_FOUND,
                EngineError::BadRange => api::BAD_PREBUFFER,
                EngineError::Internal(_) => api::TORRENT_FAILED,
                _ => api::TORRENT_UNAVAILABLE,
            })?;
        slot.owner = Some(Registration {
            instance: torrent.instance(),
            id: status.id,
        });
        slot.used = Instant::now();
        Ok(status.into())
    }

    /// End only our own sessions for this hash. Other callers' shared and
    /// individually addressed prebuffers and existing media readers continue.
    pub(crate) async fn cancel_torrent(&self, engine: &Engine, h: Id20) {
        let targets: Vec<_> = {
            let slots = self.0.lock().unwrap_or_else(|e| e.into_inner());
            slots
                .iter()
                .filter(|((hash, _), _)| *hash == h)
                .map(|((_, idx), slot)| (*idx, slot.clone()))
                .collect()
        };
        for (idx, slot) in targets {
            let mut slot = slot.lock().await;
            if let Some(reg) = slot.owner.take()
                && let Some(t) = engine.get(&h)
                && reg.instance.matches(&t)
            {
                t.cancel_prebuffer_session(reg.id, FileIdx(idx));
            }
        }
        // The vacant slot is cheaply reused or reclaimed on insertion once all
        // concurrent waiters release it. Never swap a live per-file lock.
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn registry_is_bounded_and_never_replaces_a_slot_with_waiters() {
        let warmups = Warmups::default();
        let hash: Id20 = "0123456789abcdef0123456789abcdef01234567".parse().unwrap();
        let mut slots = (0..CAPACITY as u32)
            .map(|idx| {
                warmups
                    .slot((hash, idx), true, Duration::from_secs(60))
                    .unwrap()
            })
            .collect::<Vec<_>>();
        let first = warmups
            .slot((hash, 0), false, Duration::from_secs(60))
            .unwrap();
        assert!(Arc::ptr_eq(&first, &slots[0]));
        let next = (hash, CAPACITY as u32);
        assert!(matches!(
            warmups.slot(next, true, Duration::from_secs(60)),
            Err(COMPAT_WARMUPS_FULL)
        ));
        assert!(matches!(
            warmups.slot(next, false, Duration::from_secs(60)),
            Err(api::PREBUFFER_NOT_FOUND)
        ));
        slots.pop(); // one unused vacant slot is eligible for reclamation
        assert!(warmups.slot(next, true, Duration::from_secs(60)).is_ok());
        assert_eq!(warmups.0.lock().unwrap().len(), CAPACITY);
        assert!(Arc::ptr_eq(
            &first,
            &warmups
                .slot((hash, 0), false, Duration::from_secs(60))
                .unwrap()
        ));
    }
}
