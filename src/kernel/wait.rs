//! Priority-ordered intrusive WaitQueue (0 = highest, FIFO within equal prio).
//!
//! Pure logic with zero hardware dependencies so it runs under `cargo test`.

/// Priority-ordered FIFO wait queue backed by fixed arrays (no heap).
pub struct WaitQueue<const CAP: usize> {
    head: Option<u8>,
    next: [Option<u8>; CAP],
    prio: [u8; CAP],
    in_queue: [bool; CAP],
}

impl<const CAP: usize> WaitQueue<CAP> {
    pub const fn new() -> Self {
        Self {
            head: None,
            next: [None; CAP],
            prio: [0; CAP],
            in_queue: [false; CAP],
        }
    }

    /// Insert `id` at `prio` (lower numerical value = higher priority, FIFO
    /// after existing tasks of the same priority).
    pub fn insert(&mut self, id: u8, prio: u8) {
        let idx = id as usize;
        debug_assert!(idx < CAP);
        debug_assert!(!self.in_queue[idx], "task already in wait queue");

        self.prio[idx] = prio;
        self.in_queue[idx] = true;

        match self.head {
            None => {
                self.next[idx] = None;
                self.head = Some(id);
            }
            Some(h) if prio < self.prio[h as usize] => {
                self.next[idx] = Some(h);
                self.head = Some(id);
            }
            Some(mut cur) => {
                while let Some(nxt) = self.next[cur as usize] {
                    // Use `<=` so equal-priority waiters stay in FIFO order.
                    if prio < self.prio[nxt as usize] {
                        break;
                    }
                    cur = nxt;
                }
                self.next[idx] = self.next[cur as usize];
                self.next[cur as usize] = Some(id);
            }
        }
    }

    /// Pop the highest-priority waiter (FIFO among equals).
    pub fn pop_front(&mut self) -> Option<u8> {
        let h = self.head?;
        let idx = h as usize;
        self.head = self.next[idx];
        self.next[idx] = None;
        self.in_queue[idx] = false;
        Some(h)
    }

    /// Remove `id` from anywhere in the queue. Returns `true` if it was present.
    pub fn remove(&mut self, id: u8) -> bool {
        let idx = id as usize;
        debug_assert!(idx < CAP);
        if !self.in_queue[idx] {
            return false;
        }
        self.in_queue[idx] = false;

        if self.head == Some(id) {
            self.head = self.next[idx];
            self.next[idx] = None;
            return true;
        }

        let mut cur = self.head;
        while let Some(c) = cur {
            if self.next[c as usize] == Some(id) {
                self.next[c as usize] = self.next[idx];
                self.next[idx] = None;
                return true;
            }
            cur = self.next[c as usize];
        }
        unreachable!("in_queue was true but id not found")
    }

    /// Reposition `id` when its priority changes.
    pub fn reposition(&mut self, id: u8, new_prio: u8) {
        if self.remove(id) {
            self.insert(id, new_prio);
        }
    }

    /// Return the highest-priority waiter without removing it.
    #[inline]
    pub fn peek(&self) -> Option<u8> {
        self.head
    }

    /// Return the waiter after `id`. Read it before waking `id`.
    #[inline]
    pub fn next_of(&self, id: u8) -> Option<u8> {
        self.next[id as usize]
    }

    /// Return `true` if `id` is currently in this wait queue.
    #[inline]
    pub fn contains(&self, id: u8) -> bool {
        self.in_queue[id as usize]
    }

    /// Collect all current waiter IDs in priority/FIFO order into `out` and
    /// return the count.
    #[cfg(test)]
    pub fn snapshot(&self, out: &mut [u8; CAP]) -> usize {
        let mut count = 0;
        let mut cur = self.head;
        while let Some(c) = cur {
            out[count] = c;
            count += 1;
            cur = self.next[c as usize];
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_queue_prio_and_fifo() {
        let mut wq: WaitQueue<8> = WaitQueue::new();
        wq.insert(0, 10);
        wq.insert(1, 5);
        wq.insert(2, 10);
        wq.insert(3, 5);
        wq.insert(4, 1);

        assert_eq!(wq.pop_front(), Some(4));
        assert_eq!(wq.pop_front(), Some(1));
        assert_eq!(wq.pop_front(), Some(3));
        assert_eq!(wq.pop_front(), Some(0));
        assert_eq!(wq.pop_front(), Some(2));
        assert_eq!(wq.pop_front(), None);
    }

    #[test]
    fn randomized_wait_queue_against_reference() {
        const CAP: usize = 16;
        let mut wq: WaitQueue<CAP> = WaitQueue::new();
        // Reference model: Vec<(id, prio, seq)>
        let mut ref_q: Vec<(u8, u8, u64)> = Vec::new();
        let mut seq = 0u64;

        let mut rng: u32 = 0xCAFE_F00D;
        let mut next_rand = || -> u32 {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            rng
        };

        for _ in 0..5000 {
            let op = next_rand() % 4;
            let id = (next_rand() % CAP as u32) as u8;
            let prio = (next_rand() % 32) as u8;

            match op {
                0 if !ref_q.iter().any(|&(x, _, _)| x == id) => {
                    seq += 1;
                    wq.insert(id, prio);
                    ref_q.push((id, prio, seq));
                }
                1 => {
                    let got = wq.remove(id);
                    let exp = if let Some(pos) = ref_q.iter().position(|&(x, _, _)| x == id) {
                        ref_q.remove(pos);
                        true
                    } else {
                        false
                    };
                    assert_eq!(got, exp);
                }
                2 => {
                    if let Some(entry) = ref_q.iter_mut().find(|(x, _, _)| *x == id) {
                        seq += 1;
                        entry.1 = prio;
                        entry.2 = seq;
                    }
                    wq.reposition(id, prio);
                }
                _ => {
                    let got = wq.pop_front();
                    ref_q.sort_by_key(|&(_, p, s)| (p, s));
                    let exp = if ref_q.is_empty() {
                        None
                    } else {
                        Some(ref_q.remove(0).0)
                    };
                    assert_eq!(got, exp);
                }
            }

            // Verify snapshot matches sorted reference order
            ref_q.sort_by_key(|&(_, p, s)| (p, s));
            let mut snap = [0u8; CAP];
            let n = wq.snapshot(&mut snap);
            assert_eq!(n, ref_q.len());
            for i in 0..n {
                assert_eq!(snap[i], ref_q[i].0);
            }
        }
    }
}
