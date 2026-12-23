//! O(1) 32-level ready bitmap (`CLZ`) and intrusive array-backed FIFO lists.
//!
//! Pure logic with zero hardware dependencies so it runs under `cargo test` on
//! the host.

/// 32-level priority bitmap where `0` is highest priority and `31` is lowest.
///
/// Priority `p` maps to bit `31 - p` (`1u32 << (31 - p)`), so
/// `bits.leading_zeros()` (`CLZ` on Cortex-M3) returns the highest ready
/// priority in a single instruction.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct ReadyBitmap {
    bits: u32,
}

impl ReadyBitmap {
    pub const fn new() -> Self {
        Self { bits: 0 }
    }

    #[inline]
    pub fn set(&mut self, prio: u8) {
        debug_assert!((prio as usize) < 32);
        self.bits |= 1u32 << (31 - prio);
    }

    #[inline]
    pub fn clear(&mut self, prio: u8) {
        debug_assert!((prio as usize) < 32);
        self.bits &= !(1u32 << (31 - prio));
    }

    #[inline]
    pub fn is_set(&self, prio: u8) -> bool {
        debug_assert!((prio as usize) < 32);
        (self.bits & (1u32 << (31 - prio))) != 0
    }

    /// Return the highest ready priority (`0`..`31`), or `None` if empty.
    #[inline]
    pub fn highest(&self) -> Option<u8> {
        if self.bits == 0 {
            None
        } else {
            Some(self.bits.leading_zeros() as u8)
        }
    }
}

/// Empty link. Plain `u8` links are half the size of `Option<u8>` and need no
/// tag check on the context switch path.
const NONE: u8 = u8::MAX;

/// Intrusive O(1) per-priority FIFO ready lists backed by fixed arrays.
pub struct ReadyLists<const CAP: usize, const PRIOS: usize> {
    bitmap: ReadyBitmap,
    heads: [u8; PRIOS],
    tails: [u8; PRIOS],
    prev: [u8; CAP],
    next: [u8; CAP],
    in_prio: [u8; CAP],
}

impl<const CAP: usize, const PRIOS: usize> ReadyLists<CAP, PRIOS> {
    pub const fn new() -> Self {
        assert!(CAP <= NONE as usize && PRIOS <= 32);
        Self {
            bitmap: ReadyBitmap::new(),
            heads: [NONE; PRIOS],
            tails: [NONE; PRIOS],
            prev: [NONE; CAP],
            next: [NONE; CAP],
            in_prio: [NONE; CAP],
        }
    }

    /// Append `id` to the back of priority `prio`'s FIFO list in O(1).
    pub fn push_back(&mut self, id: u8, prio: u8) {
        let idx = id as usize;
        let p = prio as usize;
        debug_assert!(idx < CAP && p < PRIOS);
        debug_assert!(self.in_prio[idx] == NONE, "task already in a ready list");

        let tail = self.tails[p];
        self.prev[idx] = tail;
        self.next[idx] = NONE;
        if tail == NONE {
            self.heads[p] = id;
            self.bitmap.set(prio);
        } else {
            self.next[tail as usize] = id;
        }
        self.tails[p] = id;
        self.in_prio[idx] = prio;
    }

    /// Prepend `id` to the front of priority `prio`'s FIFO list in O(1).
    /// Used when a task is preempted by a higher priority so it resumes first
    /// among its equal-priority peers.
    pub fn push_front(&mut self, id: u8, prio: u8) {
        let idx = id as usize;
        let p = prio as usize;
        debug_assert!(idx < CAP && p < PRIOS);
        debug_assert!(self.in_prio[idx] == NONE, "task already in a ready list");

        let head = self.heads[p];
        self.prev[idx] = NONE;
        self.next[idx] = head;
        if head == NONE {
            self.tails[p] = id;
            self.bitmap.set(prio);
        } else {
            self.prev[head as usize] = id;
        }
        self.heads[p] = id;
        self.in_prio[idx] = prio;
    }

    /// Remove and return the front task of priority `prio`'s FIFO list in O(1).
    pub fn pop_front(&mut self, prio: u8) -> Option<u8> {
        let p = prio as usize;
        debug_assert!(p < PRIOS);
        let head = self.heads[p];
        if head == NONE {
            return None;
        }
        let idx = head as usize;

        let nxt = self.next[idx];
        self.heads[p] = nxt;
        if nxt == NONE {
            self.tails[p] = NONE;
            self.bitmap.clear(prio);
        } else {
            self.prev[nxt as usize] = NONE;
        }
        self.in_prio[idx] = NONE;
        Some(head)
    }

    /// Remove `id` from whichever priority list it currently resides in, in O(1).
    pub fn remove(&mut self, id: u8) -> bool {
        let idx = id as usize;
        debug_assert!(idx < CAP);
        let prio = self.in_prio[idx];
        if prio == NONE {
            return false;
        }
        let p = prio as usize;

        let prv = self.prev[idx];
        let nxt = self.next[idx];
        if prv == NONE {
            self.heads[p] = nxt;
        } else {
            self.next[prv as usize] = nxt;
        }
        if nxt == NONE {
            self.tails[p] = prv;
        } else {
            self.prev[nxt as usize] = prv;
        }
        if self.heads[p] == NONE {
            self.bitmap.clear(prio);
        }
        self.in_prio[idx] = NONE;
        true
    }

    /// Highest priority that currently has at least one ready task.
    #[inline]
    pub fn highest_ready(&self) -> Option<u8> {
        self.bitmap.highest()
    }

    /// Return true if `id` is currently in any ready list.
    #[inline]
    pub fn contains(&self, id: u8) -> bool {
        self.in_prio[id as usize] != NONE
    }

    /// Return true if priority `prio`'s bitmap bit is set.
    #[inline]
    pub fn is_prio_set(&self, prio: u8) -> bool {
        self.bitmap.is_set(prio)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitmap_clz_order() {
        let mut bm = ReadyBitmap::new();
        assert_eq!(bm.highest(), None);

        bm.set(31);
        assert_eq!(bm.highest(), Some(31));
        bm.set(15);
        assert_eq!(bm.highest(), Some(15));
        bm.set(0);
        assert_eq!(bm.highest(), Some(0));

        bm.clear(0);
        assert_eq!(bm.highest(), Some(15));
        bm.clear(15);
        assert_eq!(bm.highest(), Some(31));
        bm.clear(31);
        assert_eq!(bm.highest(), None);
    }

    #[test]
    fn ready_lists_fifo_and_front_remove() {
        let mut rl: ReadyLists<8, 32> = ReadyLists::new();
        rl.push_back(1, 5);
        rl.push_back(2, 5);
        rl.push_front(0, 5);
        // Expected order: 0, 1, 2
        assert!(rl.remove(1));
        assert!(!rl.remove(1));
        assert_eq!(rl.pop_front(5), Some(0));
        assert_eq!(rl.pop_front(5), Some(2));
        assert_eq!(rl.pop_front(5), None);
        assert_eq!(rl.highest_ready(), None);
    }

    #[test]
    fn randomized_against_reference_model() {
        const CAP: usize = 16;
        const PRIOS: usize = 32;
        let mut rl: ReadyLists<CAP, PRIOS> = ReadyLists::new();
        let mut ref_lists: [Vec<u8>; PRIOS] = std::array::from_fn(|_| Vec::new());

        let mut rng: u32 = 0x1234_5678;
        let mut next_rand = || -> u32 {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            rng
        };

        for _ in 0..5000 {
            let op = next_rand() % 4;
            let id = (next_rand() % CAP as u32) as u8;
            let prio = (next_rand() % PRIOS as u32) as u8;

            let in_ref = ref_lists.iter().any(|v| v.contains(&id));
            match op {
                0 if !in_ref => {
                    rl.push_back(id, prio);
                    ref_lists[prio as usize].push(id);
                }
                1 if !in_ref => {
                    rl.push_front(id, prio);
                    ref_lists[prio as usize].insert(0, id);
                }
                2 => {
                    let got = rl.pop_front(prio);
                    let exp = if ref_lists[prio as usize].is_empty() {
                        None
                    } else {
                        Some(ref_lists[prio as usize].remove(0))
                    };
                    assert_eq!(got, exp);
                }
                _ => {
                    let got = rl.remove(id);
                    let mut exp = false;
                    for v in ref_lists.iter_mut() {
                        if let Some(pos) = v.iter().position(|&x| x == id) {
                            v.remove(pos);
                            exp = true;
                            break;
                        }
                    }
                    assert_eq!(got, exp);
                }
            }

            // Invariant: after every step, bitmap bit p is set iff ref_lists[p] is non-empty
            let mut expected_highest = None;
            for p in 0..PRIOS {
                let non_empty = !ref_lists[p].is_empty();
                assert_eq!(rl.is_prio_set(p as u8), non_empty);
                if non_empty && expected_highest.is_none() {
                    expected_highest = Some(p as u8);
                }
            }
            assert_eq!(rl.highest_ready(), expected_highest);
        }
    }
}
