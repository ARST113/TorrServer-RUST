//! Store model: per-piece generation, filled blocks, allocated slabs, hash cursor and
//! published state. It mirrors what the engine's PartialPiece / VerifiedPiece table
//! would do with the scheduler's commands, and reports every command that the real
//! store could not honor (those become simulator violations).

use std::sync::Arc;

use seedpipe_types::{BLOCK_LEN, BitSet, BlockKey, Gen, Geometry, PeerSlot, PieceIdx, Tick};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PieceState {
    /// No memory.
    Absent,
    /// Requests went out for this generation; blocks may be filled.
    Partial,
    /// Verified and readable.
    Published,
}

#[derive(Clone, Debug)]
struct Slot {
    generation: Gen,
    state: PieceState,
    filled: BitSet,
    /// Blocks that came from a corrupt peer.
    bad: BitSet,
    slabs: BitSet,
    contributors: Vec<PeerSlot>,
    /// End of the last submitted hash job (the cursor the next job must start at).
    hash_submitted: u32,
    hash_inflight: bool,
    /// Verdict of the completed hash for this generation.
    verdict: Option<bool>,
    evictable: bool,
    evictable_since: Tick,
    read: bool,
}

impl Slot {
    fn new(generation: Gen) -> Self {
        Self {
            generation,
            state: PieceState::Absent,
            filled: BitSet::new(0),
            bad: BitSet::new(0),
            slabs: BitSet::new(0),
            contributors: Vec::new(),
            hash_submitted: 0,
            hash_inflight: false,
            verdict: None,
            evictable: false,
            evictable_since: 0,
            read: false,
        }
    }
}

/// Outcome of a block arriving for `(piece, generation)`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Claim {
    /// The block was empty and is now filled.
    Committed,
    /// Another copy already filled it (or the piece is already published).
    Dup,
    /// The request's generation is no longer current.
    Stale,
}

/// What a `Reset` dropped.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Dropped {
    /// Bytes of filled blocks that were thrown away.
    pub bytes: u64,
    /// The piece had failed its hash.
    pub failed: bool,
    /// The piece was published (readable) before.
    pub was_published: bool,
}

/// A hash job as the store saw it at submission.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct HashJob {
    pub piece: PieceIdx,
    pub generation: Gen,
    pub to: u32,
    /// Set when the job finishes the piece: whether every block is clean.
    pub verdict: Option<bool>,
}

#[derive(Clone, Debug)]
pub struct Store {
    geom: Arc<Geometry>,
    slots: Vec<Slot>,
    slabs_held: u32,
    partials: u32,
    pub peak_slabs: u32,
    pub peak_partials: u32,
    /// Requests whose generation was newer than the store's, for a piece that still
    /// had memory (an implicit reset without a `Reset` command).
    pub implicit_resets: u64,
}

impl Store {
    pub fn new(geom: Arc<Geometry>) -> Self {
        let n = geom.num_pieces() as usize;
        Self {
            geom,
            slots: vec![Slot::new(Gen(0)); n],
            slabs_held: 0,
            partials: 0,
            peak_slabs: 0,
            peak_partials: 0,
            implicit_resets: 0,
        }
    }

    fn slot(&self, p: PieceIdx) -> Option<&Slot> {
        self.slots.get(p.usize())
    }

    pub fn slabs_held(&self) -> u32 {
        self.slabs_held
    }
    pub fn partials(&self) -> u32 {
        self.partials
    }
    pub fn state(&self, p: PieceIdx) -> PieceState {
        self.slot(p).map_or(PieceState::Absent, |s| s.state)
    }
    pub fn generation(&self, p: PieceIdx) -> Gen {
        self.slot(p).map_or(Gen(0), |s| s.generation)
    }
    pub fn is_published(&self, p: PieceIdx) -> bool {
        self.state(p) == PieceState::Published
    }
    /// Bytes of published pieces after `p`.
    pub fn published_bytes_after(&self, p: PieceIdx) -> u64 {
        (p.0 + 1..self.geom.num_pieces())
            .map(PieceIdx)
            .filter(|&q| self.is_published(q))
            .map(|q| self.geom.piece_size(q) as u64)
            .sum()
    }
    /// A published piece containing a corrupt block: serving it would be wrong bytes.
    pub fn is_bad(&self, p: PieceIdx) -> bool {
        self.slot(p).is_some_and(|s| s.bad.any())
    }
    pub fn is_filled(&self, k: BlockKey) -> bool {
        self.slot(k.piece)
            .is_some_and(|s| s.filled.get(k.block as usize))
    }
    pub fn filled_blocks(&self, p: PieceIdx) -> usize {
        self.slot(p).map_or(0, |s| s.filled.count_ones())
    }
    pub fn contributors(&self, p: PieceIdx) -> &[PeerSlot] {
        self.slot(p).map_or(&[], |s| s.contributors.as_slice())
    }

    fn free(&mut self, i: usize) -> Dropped {
        let piece = PieceIdx(i as u32);
        let geom = &self.geom;
        let s = &mut self.slots[i];
        let bytes = s
            .filled
            .iter_ones()
            .map(|b| {
                geom.block_size(BlockKey {
                    piece,
                    block: b as u16,
                }) as u64
            })
            .sum::<u64>();
        let d = Dropped {
            bytes,
            failed: s.verdict == Some(false),
            was_published: s.state == PieceState::Published,
        };
        self.slabs_held -= s.slabs.count_ones() as u32;
        if s.state == PieceState::Partial {
            self.partials -= 1;
        }
        let generation = s.generation;
        *s = Slot::new(generation);
        d
    }

    fn bump_peaks(&mut self) {
        self.peak_slabs = self.peak_slabs.max(self.slabs_held);
        self.peak_partials = self.peak_partials.max(self.partials);
    }

    /// A Request for `key` at `generation` went out: the engine allocates the
    /// block's slab (the scheduler must already hold a reservation for it).
    pub fn note_request(&mut self, key: BlockKey, generation: Gen) -> Result<(), String> {
        let i = key.piece.usize();
        let Some(s) = self.slots.get(i) else {
            return Err(format!("request for piece {} out of range", key.piece));
        };
        if key.block >= self.geom.blocks_in(key.piece) {
            return Err(format!("request for block {key} out of range"));
        }
        if generation < s.generation {
            return Err(format!(
                "request {key} with stale generation {} (store has {})",
                generation.0, s.generation.0
            ));
        }
        if generation > s.generation {
            if s.state != PieceState::Absent {
                self.implicit_resets += 1;
            }
            self.free(i);
            self.slots[i].generation = generation;
        }
        let blocks = self.geom.blocks_in(key.piece) as usize;
        let slabs = self.geom.slabs_in(key.piece) as usize;
        let s = &mut self.slots[i];
        match s.state {
            PieceState::Published => {
                return Err(format!(
                    "request {key} for a published piece (generation {})",
                    generation.0
                ));
            }
            PieceState::Absent => {
                s.state = PieceState::Partial;
                s.filled = BitSet::new(blocks);
                s.bad = BitSet::new(blocks);
                s.slabs = BitSet::new(slabs);
                self.partials += 1;
            }
            PieceState::Partial => {}
        }
        let s = &mut self.slots[i];
        let slab = Geometry::slab_of(key.block) as usize;
        if !s.slabs.set(slab, true) {
            self.slabs_held += 1;
        }
        self.bump_peaks();
        Ok(())
    }

    /// A block arrived from `peer` for a request made at `generation`.
    pub fn claim(
        &mut self,
        key: BlockKey,
        generation: Gen,
        peer: PeerSlot,
        corrupt: bool,
    ) -> Claim {
        let Some(s) = self.slots.get_mut(key.piece.usize()) else {
            return Claim::Stale;
        };
        if generation != s.generation {
            return Claim::Stale;
        }
        match s.state {
            PieceState::Absent => Claim::Stale,
            PieceState::Published => Claim::Dup,
            PieceState::Partial => {
                if s.filled.set(key.block as usize, true) {
                    return Claim::Dup;
                }
                if corrupt {
                    s.bad.set(key.block as usize, true);
                }
                if !s.contributors.contains(&peer) {
                    s.contributors.push(peer);
                }
                Claim::Committed
            }
        }
    }

    /// Validate a `Hash` command and return the job to run.
    pub fn hash_submit(
        &mut self,
        piece: PieceIdx,
        generation: Gen,
        from: u32,
        to: u32,
    ) -> Result<HashJob, String> {
        let size = self.geom.piece_size(piece);
        let Some(s) = self.slots.get_mut(piece.usize()) else {
            return Err(format!("hash of piece {piece} out of range"));
        };
        if generation != s.generation || s.state != PieceState::Partial {
            return Err(format!(
                "hash of piece {piece} generation {} but store has generation {} in state {:?}",
                generation.0, s.generation.0, s.state
            ));
        }
        if s.hash_inflight {
            return Err(format!(
                "second hash job for piece {piece} while one is in flight"
            ));
        }
        if from != s.hash_submitted || to <= from || to > size {
            return Err(format!(
                "hash of piece {piece} bytes {from}..{to} out of order (cursor {}, size {size})",
                s.hash_submitted
            ));
        }
        let first = (from / BLOCK_LEN) as usize;
        let last = to.div_ceil(BLOCK_LEN) as usize;
        if let Some(b) = (first..last).find(|&b| !s.filled.get(b)) {
            return Err(format!(
                "hash of piece {piece} bytes {from}..{to} covers unfilled block {b}"
            ));
        }
        s.hash_inflight = true;
        s.hash_submitted = to;
        let verdict = (to == size).then(|| !s.bad.any());
        Ok(HashJob {
            piece,
            generation,
            to,
            verdict,
        })
    }

    /// A hash job finished. Returns false if its generation is gone (stale result).
    pub fn hash_done(&mut self, job: &HashJob) -> bool {
        let Some(s) = self.slots.get_mut(job.piece.usize()) else {
            return false;
        };
        if s.generation != job.generation || s.state != PieceState::Partial {
            return false;
        }
        s.hash_inflight = false;
        if job.verdict.is_some() {
            s.verdict = job.verdict;
        }
        true
    }

    /// `Publish`: only a fully hashed, clean piece of the current generation.
    pub fn publish(&mut self, piece: PieceIdx, generation: Gen) -> Result<(), String> {
        let Some(s) = self.slots.get_mut(piece.usize()) else {
            return Err(format!("publish of piece {piece} out of range"));
        };
        if s.generation != generation {
            return Err(format!(
                "publish of piece {piece} generation {} but store has {}",
                generation.0, s.generation.0
            ));
        }
        if s.state != PieceState::Partial {
            return Err(format!("publish of piece {piece} in state {:?}", s.state));
        }
        if !s.filled.all() {
            return Err(format!(
                "publish of piece {piece} with {}/{} blocks",
                s.filled.count_ones(),
                s.filled.len()
            ));
        }
        if s.hash_inflight || s.verdict != Some(true) {
            return Err(format!(
                "publish of piece {piece} without a passing hash (verdict {:?})",
                s.verdict
            ));
        }
        s.state = PieceState::Published;
        s.read = false;
        self.partials -= 1;
        Ok(())
    }

    /// `Reset`: drop the piece's memory and move to `new_generation`.
    pub fn reset(&mut self, piece: PieceIdx, new_generation: Gen) -> Result<Dropped, String> {
        let Some(s) = self.slots.get(piece.usize()) else {
            return Err(format!("reset of piece {piece} out of range"));
        };
        if new_generation <= s.generation {
            return Err(format!(
                "reset of piece {piece} to generation {} does not advance {}",
                new_generation.0, s.generation.0
            ));
        }
        let d = self.free(piece.usize());
        self.slots[piece.usize()].generation = new_generation;
        Ok(d)
    }

    /// `Evict` (or store-side eviction): free a published piece. Returns whether a
    /// reader had read it.
    pub fn evict(&mut self, piece: PieceIdx) -> Result<bool, String> {
        let Some(s) = self.slots.get(piece.usize()) else {
            return Err(format!("evict of piece {piece} out of range"));
        };
        if s.state != PieceState::Published {
            return Err(format!("evict of piece {piece} in state {:?}", s.state));
        }
        let read = s.read;
        self.free(piece.usize());
        Ok(read)
    }

    /// A published piece marked evictable: what `pressure_victims` picks.
    pub fn evictable_published(&self, piece: PieceIdx) -> bool {
        self.slots
            .get(piece.usize())
            .is_some_and(|s| s.state == PieceState::Published && s.evictable)
    }

    pub fn set_evictable(&mut self, piece: PieceIdx, on: bool, now: Tick) {
        if let Some(s) = self.slots.get_mut(piece.usize())
            && s.evictable != on
        {
            s.evictable = on;
            s.evictable_since = now;
        }
    }

    pub fn mark_read(&mut self, piece: PieceIdx) {
        if let Some(s) = self.slots.get_mut(piece.usize()) {
            s.read = true;
        }
    }

    /// Cross-torrent pressure: pick evictable published pieces, oldest mark first,
    /// skipping `protected`, until `need` slabs are covered. Does not evict them.
    pub fn pressure_victims(
        &self,
        need: u32,
        protected: impl Fn(PieceIdx) -> bool,
    ) -> Vec<PieceIdx> {
        let mut c: Vec<(Tick, u32)> = self
            .slots
            .iter()
            .enumerate()
            .filter(|(i, s)| {
                s.state == PieceState::Published && s.evictable && !protected(PieceIdx(*i as u32))
            })
            .map(|(i, s)| (s.evictable_since, i as u32))
            .collect();
        c.sort_unstable();
        let mut out = Vec::new();
        let mut got = 0u32;
        for (_, i) in c {
            if got >= need {
                break;
            }
            got += self.slots[i as usize].slabs.count_ones() as u32;
            out.push(PieceIdx(i));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Store {
        // 4 pieces of 128 KiB = 8 blocks, 2 slabs each.
        Store::new(Arc::new(
            Geometry::new(128 * 1024, &[512 * 1024]).unwrap_or_else(|e| panic!("{e}")),
        ))
    }

    fn fill(s: &mut Store, piece: u32, generation: Gen, corrupt_block: Option<u16>) {
        for b in 0..8u16 {
            let k = BlockKey::new(piece, b);
            s.note_request(k, generation)
                .unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(
                s.claim(k, generation, PeerSlot(1), corrupt_block == Some(b)),
                Claim::Committed
            );
        }
    }

    #[test]
    fn slabs_allocated_per_request() {
        let mut s = store();
        s.note_request(BlockKey::new(0, 0), Gen(0))
            .unwrap_or_else(|e| panic!("{e}"));
        s.note_request(BlockKey::new(0, 3), Gen(0))
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(s.slabs_held(), 1);
        s.note_request(BlockKey::new(0, 4), Gen(0))
            .unwrap_or_else(|e| panic!("{e}"));
        s.note_request(BlockKey::new(1, 7), Gen(0))
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(s.slabs_held(), 3);
        assert_eq!(s.partials(), 2);
        assert_eq!(s.peak_partials, 2);
    }

    #[test]
    fn claim_outcomes() {
        let mut s = store();
        let k = BlockKey::new(2, 1);
        s.note_request(k, Gen(0)).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(s.claim(k, Gen(0), PeerSlot(1), false), Claim::Committed);
        assert_eq!(s.claim(k, Gen(0), PeerSlot(2), false), Claim::Dup);
        assert_eq!(s.reset(PieceIdx(2), Gen(1)).map(|d| d.bytes), Ok(16 * 1024));
        assert_eq!(s.claim(k, Gen(0), PeerSlot(1), false), Claim::Stale);
        assert_eq!(s.slabs_held(), 0);
        assert!(s.note_request(k, Gen(0)).is_err(), "stale request");
        assert!(s.reset(PieceIdx(2), Gen(1)).is_err(), "reset must advance");
    }

    #[test]
    fn hash_then_publish_and_evict() {
        let mut s = store();
        fill(&mut s, 0, Gen(0), None);
        assert!(s.publish(PieceIdx(0), Gen(0)).is_err(), "not hashed");
        assert!(s.hash_submit(PieceIdx(0), Gen(0), 0, 65536).is_ok());
        assert!(
            s.hash_submit(PieceIdx(0), Gen(0), 65536, 131072).is_err(),
            "one job in flight"
        );
        let j1 = HashJob {
            piece: PieceIdx(0),
            generation: Gen(0),
            to: 65536,
            verdict: None,
        };
        assert!(s.hash_done(&j1));
        assert!(
            s.hash_submit(PieceIdx(0), Gen(0), 0, 131072).is_err(),
            "must continue at cursor"
        );
        let j2 = s
            .hash_submit(PieceIdx(0), Gen(0), 65536, 131072)
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(j2.verdict, Some(true));
        assert!(s.hash_done(&j2));
        assert_eq!(s.publish(PieceIdx(0), Gen(0)), Ok(()));
        assert!(s.is_published(PieceIdx(0)));
        assert_eq!(s.partials(), 0);
        assert_eq!(s.evict(PieceIdx(0)), Ok(false));
        assert_eq!(s.slabs_held(), 0);
        assert!(s.evict(PieceIdx(0)).is_err());
    }

    #[test]
    fn corrupt_block_fails_verdict() {
        let mut s = store();
        fill(&mut s, 1, Gen(0), Some(5));
        let j = s
            .hash_submit(PieceIdx(1), Gen(0), 0, 131072)
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(j.verdict, Some(false));
        assert!(s.hash_done(&j));
        assert!(s.publish(PieceIdx(1), Gen(0)).is_err());
        let d = s
            .reset(PieceIdx(1), Gen(1))
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(d.failed);
        assert_eq!(d.bytes, 131072);
    }

    #[test]
    fn hash_over_unfilled_is_refused() {
        let mut s = store();
        let k = BlockKey::new(3, 0);
        s.note_request(k, Gen(0)).unwrap_or_else(|e| panic!("{e}"));
        s.claim(k, Gen(0), PeerSlot(0), false);
        assert!(s.hash_submit(PieceIdx(3), Gen(0), 0, 16384).is_ok());
        let mut s2 = store();
        s2.note_request(k, Gen(0)).unwrap_or_else(|e| panic!("{e}"));
        assert!(s2.hash_submit(PieceIdx(3), Gen(0), 0, 16384).is_err());
    }

    #[test]
    fn pressure_picks_oldest_evictable() {
        let mut s = store();
        for p in 0..3 {
            fill(&mut s, p, Gen(0), None);
            let j = s
                .hash_submit(PieceIdx(p), Gen(0), 0, 131072)
                .unwrap_or_else(|e| panic!("{e}"));
            s.hash_done(&j);
            s.publish(PieceIdx(p), Gen(0))
                .unwrap_or_else(|e| panic!("{e}"));
        }
        s.set_evictable(PieceIdx(2), true, 10);
        s.set_evictable(PieceIdx(0), true, 20);
        assert_eq!(s.pressure_victims(1, |_| false), vec![PieceIdx(2)]);
        assert_eq!(
            s.pressure_victims(3, |_| false),
            vec![PieceIdx(2), PieceIdx(0)]
        );
        assert_eq!(
            s.pressure_victims(3, |p| p == PieceIdx(2)),
            vec![PieceIdx(0)]
        );
    }
}
