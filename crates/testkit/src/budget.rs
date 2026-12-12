//! A plain counting [`SlabBudget`] for the simulator and tests.

use seedpipe_types::{Admit, Full, SLAB_LEN, SlabBudget};

/// Counters kept by [`CountingBudget`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BudgetStats {
    /// Highest number of slabs held at any time.
    pub peak_held: u32,
    /// Successful `try_reserve` calls and the slabs they reserved.
    pub reserves: u64,
    pub reserved_slabs: u64,
    pub released_slabs: u64,
    /// Refused reservations.
    pub full_normal: u64,
    pub full_critical: u64,
    /// Critical reservations that went over the cap (used the emergency headroom).
    pub critical_over_cap: u64,
    /// `release` of more slabs than were held (a scheduler accounting bug).
    pub release_underflow: u64,
    /// Highest cap set (a cache burst raises it).
    pub peak_cap: u32,
    /// Cap changes, and those that put the cap below the slabs held (the cap no
    /// longer bounded the memory in use: a burst shrink bug).
    pub cap_changes: u64,
    pub cap_below_held: u64,
}

/// Slab budget with a cap and an emergency headroom of one piece for
/// [`Admit::Critical`] (DESIGN §6, rule R1).
#[derive(Clone, Debug)]
pub struct CountingBudget {
    cap: u32,
    emergency: u32,
    held: u32,
    stats: BudgetStats,
}

impl CountingBudget {
    pub fn new(cap_slabs: u32, emergency_slabs: u32) -> Self {
        Self {
            cap: cap_slabs,
            emergency: emergency_slabs,
            held: 0,
            stats: BudgetStats {
                peak_cap: cap_slabs,
                ..BudgetStats::default()
            },
        }
    }

    /// Cap of `cap_bytes` (rounded down to slabs) with one piece of headroom.
    pub fn for_bytes(cap_bytes: u64, piece_len: u32) -> Self {
        let cap = u32::try_from(cap_bytes / SLAB_LEN as u64).unwrap_or(u32::MAX);
        let emergency = piece_len.div_ceil(SLAB_LEN);
        Self::new(cap, emergency)
    }

    pub fn cap(&self) -> u32 {
        self.cap
    }
    /// Change the cap, as a cache burst does. Lowering it below the slabs held is
    /// counted ([`BudgetStats::cap_below_held`]); a correct shrink never does.
    pub fn set_cap(&mut self, cap_slabs: u32) {
        if cap_slabs < self.held {
            self.stats.cap_below_held += 1;
        }
        self.cap = cap_slabs;
        self.stats.cap_changes += 1;
        self.stats.peak_cap = self.stats.peak_cap.max(cap_slabs);
    }
    pub fn emergency(&self) -> u32 {
        self.emergency
    }
    pub fn held(&self) -> u32 {
        self.held
    }
    /// Slabs currently held above the cap (only possible through Critical).
    pub fn over_cap(&self) -> u32 {
        self.held.saturating_sub(self.cap)
    }
    pub fn stats(&self) -> &BudgetStats {
        &self.stats
    }
}

impl SlabBudget for CountingBudget {
    fn try_reserve(&mut self, slabs: u32, admit: Admit) -> Result<(), Full> {
        let limit = match admit {
            Admit::Normal => self.cap,
            Admit::Critical => self.cap.saturating_add(self.emergency),
        };
        let want = self.held as u64 + slabs as u64;
        if want > limit as u64 {
            match admit {
                Admit::Normal => self.stats.full_normal += 1,
                Admit::Critical => self.stats.full_critical += 1,
            }
            return Err(Full);
        }
        self.held += slabs;
        if self.held > self.cap {
            self.stats.critical_over_cap += 1;
        }
        self.stats.reserves += 1;
        self.stats.reserved_slabs += slabs as u64;
        self.stats.peak_held = self.stats.peak_held.max(self.held);
        Ok(())
    }

    fn release(&mut self, slabs: u32) {
        if slabs > self.held {
            self.stats.release_underflow += 1;
        }
        self.held = self.held.saturating_sub(slabs);
        self.stats.released_slabs += slabs as u64;
    }

    fn headroom(&self) -> u32 {
        self.cap.saturating_sub(self.held)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_stops_at_cap() {
        let mut b = CountingBudget::new(10, 4);
        assert_eq!(b.try_reserve(6, Admit::Normal), Ok(()));
        assert_eq!(b.headroom(), 4);
        assert_eq!(b.try_reserve(5, Admit::Normal), Err(Full));
        assert_eq!(b.try_reserve(4, Admit::Normal), Ok(()));
        assert_eq!(b.headroom(), 0);
        assert_eq!(b.try_reserve(1, Admit::Normal), Err(Full));
        assert_eq!(b.stats().full_normal, 2);
        assert_eq!(b.over_cap(), 0);
    }

    #[test]
    fn critical_uses_one_piece_of_headroom() {
        let mut b = CountingBudget::new(10, 4);
        assert_eq!(b.try_reserve(10, Admit::Normal), Ok(()));
        assert_eq!(b.try_reserve(3, Admit::Critical), Ok(()));
        assert_eq!(b.over_cap(), 3);
        assert_eq!(b.headroom(), 0);
        assert_eq!(
            b.try_reserve(2, Admit::Critical),
            Err(Full),
            "headroom is one piece"
        );
        assert_eq!(b.try_reserve(1, Admit::Critical), Ok(()));
        assert_eq!(b.held(), 14);
        assert_eq!(b.stats().peak_held, 14);
        assert_eq!(b.stats().critical_over_cap, 2);
        assert_eq!(b.stats().full_critical, 1);
        // Normal never goes over the cap, even when critical already did.
        assert_eq!(b.try_reserve(1, Admit::Normal), Err(Full));
    }

    #[test]
    fn release_and_peak() {
        let mut b = CountingBudget::new(8, 2);
        assert_eq!(b.try_reserve(5, Admit::Normal), Ok(()));
        b.release(3);
        assert_eq!(b.held(), 2);
        assert_eq!(b.stats().peak_held, 5);
        b.release(5);
        assert_eq!(b.held(), 0);
        assert_eq!(b.stats().release_underflow, 1);
        assert_eq!(b.stats().released_slabs, 8);
    }

    #[test]
    fn cap_changes_are_counted() {
        let mut b = CountingBudget::new(8, 2);
        assert_eq!(b.try_reserve(6, Admit::Normal), Ok(()));
        b.set_cap(16);
        assert_eq!(b.try_reserve(10, Admit::Normal), Ok(()));
        b.set_cap(16);
        b.set_cap(12);
        assert_eq!(b.over_cap(), 4);
        let st = b.stats();
        assert_eq!((st.peak_cap, st.cap_changes, st.cap_below_held), (16, 3, 1));
    }

    #[test]
    fn for_bytes_rounds() {
        let b = CountingBudget::for_bytes(64 * 1024 * 1024, 2 * 1024 * 1024);
        assert_eq!(b.cap(), 1024);
        assert_eq!(b.emergency(), 32);
        let b = CountingBudget::for_bytes(100_000, 100_000);
        assert_eq!(b.cap(), 1);
        assert_eq!(b.emergency(), 2);
    }
}
