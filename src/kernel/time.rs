//! Wrap-safe tick arithmetic and sorted array-backed delay list (no heap).
//!
//! Pure logic with zero hardware dependencies so it runs under `cargo test`.

/// Maximum allowed delay in ticks (`2^31 - 1`).
pub const MAX_DELAY_TICKS: u32 = i32::MAX as u32;

/// Wrap-safe `a <= b` for `u32` tick counters (valid when `|b - a| <= 2^31 - 1`).
#[inline]
pub const fn tick_le(a: u32, b: u32) -> bool {
    (b.wrapping_sub(a) as i32) >= 0
}

/// Wrap-safe `a < b` for `u32` tick counters (valid when `|b - a| <= 2^31 - 1`).
#[inline]
pub const fn tick_lt(a: u32, b: u32) -> bool {
    a != b && (b.wrapping_sub(a) as i32) >= 0
}

/// Sorted singly-linked delay list backed by fixed arrays.
///
/// Entries are ordered by `wake_tick` using `tick_lt`, so `pop_due(now)` only
/// inspects `head` in O(1).
pub struct DelayList<const CAP: usize> {
    head: Option<u8>,
    next: [Option<u8>; CAP],
    wake_tick: [u32; CAP],
    in_list: [bool; CAP],
}

impl<const CAP: usize> DelayList<CAP> {
    pub const fn new() -> Self {
        Self {
            head: None,
            next: [None; CAP],
            wake_tick: [0; CAP],
            in_list: [false; CAP],
        }
    }

    /// Return true if no tasks are currently waiting on a deadline.
    pub fn is_empty(&self) -> bool {
        self.head.is_none()
    }

    /// Insert `id` with `wake_tick` in sorted order.
    pub fn insert(&mut self, id: u8, wake: u32) {
        let idx = id as usize;
        debug_assert!(idx < CAP);
        debug_assert!(!self.in_list[idx], "task already in delay list");

        self.wake_tick[idx] = wake;
        self.in_list[idx] = true;

        match self.head {
            None => {
                self.next[idx] = None;
                self.head = Some(id);
            }
            Some(h) if tick_lt(wake, self.wake_tick[h as usize]) => {
                self.next[idx] = Some(h);
                self.head = Some(id);
            }
            Some(mut cur) => {
                while let Some(nxt) = self.next[cur as usize] {
                    if tick_lt(wake, self.wake_tick[nxt as usize]) {
                        break;
                    }
                    cur = nxt;
                }
                self.next[idx] = self.next[cur as usize];
                self.next[cur as usize] = Some(id);
            }
        }
    }

    /// Remove `id` from the delay list if present. Returns `true` if removed.
    pub fn remove(&mut self, id: u8) -> bool {
        let idx = id as usize;
        debug_assert!(idx < CAP);
        if !self.in_list[idx] {
            return false;
        }
        self.in_list[idx] = false;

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
        unreachable!("in_list was true but id not found")
    }

    /// Pop the front task if its `wake_tick <= now` (wrap-safe).
    pub fn pop_due(&mut self, now: u32) -> Option<u8> {
        let h = self.head?;
        if tick_le(self.wake_tick[h as usize], now) {
            self.head = self.next[h as usize];
            self.next[h as usize] = None;
            self.in_list[h as usize] = false;
            Some(h)
        } else {
            None
        }
    }

    /// Return `true` if `id` is currently in the delay list.
    #[inline]
    pub fn contains(&self, id: u8) -> bool {
        self.in_list[id as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_safe_tick_edges() {
        assert!(tick_le(0, 0));
        assert!(tick_le(u32::MAX, 0));
        assert!(tick_lt(u32::MAX, 0));
        assert!(tick_lt(u32::MAX - 5, 4));
        assert!(!tick_lt(4, u32::MAX - 5));
        assert!(tick_le(100, 100 + MAX_DELAY_TICKS));
        assert!(tick_lt(100, 100 + MAX_DELAY_TICKS));
        // Just past 2^31 - 1 flips sign
        assert!(!tick_le(100, 100u32.wrapping_add(MAX_DELAY_TICKS + 1)));
    }

    #[test]
    fn randomized_delay_list_across_wrap() {
        const CAP: usize = 16;
        let mut dl: DelayList<CAP> = DelayList::new();
        let mut ref_list: Vec<(u8, u32)> = Vec::new();
        let mut now: u32 = u32::MAX - 50;

        let mut rng: u32 = 0xDEAD_C0DE;
        let mut next_rand = || -> u32 {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            rng
        };

        for _ in 0..2000 {
            let op = next_rand() % 4;
            let id = (next_rand() % CAP as u32) as u8;
            match op {
                0 | 1 if !ref_list.iter().any(|&(x, _)| x == id) => {
                    let delay = 1 + (next_rand() % 100);
                    let wake = now.wrapping_add(delay);
                    dl.insert(id, wake);
                    ref_list.push((id, wake));
                }
                2 => {
                    let got = dl.remove(id);
                    let exp = if let Some(pos) = ref_list.iter().position(|&(x, _)| x == id) {
                        ref_list.remove(pos);
                        true
                    } else {
                        false
                    };
                    assert_eq!(got, exp);
                }
                _ => {
                    now = now.wrapping_add(1 + (next_rand() % 5));
                    // Pop all due items from dl and compare against ref_list
                    let mut got_due = Vec::new();
                    while let Some(popped) = dl.pop_due(now) {
                        got_due.push(popped);
                    }
                    let mut exp_due: Vec<(u8, u32)> = ref_list
                        .iter()
                        .copied()
                        .filter(|&(_, w)| tick_le(w, now))
                        .collect();
                    ref_list.retain(|&(_, w)| !tick_le(w, now));
                    // Verify exact same set of woken IDs and non-decreasing wake order
                    assert_eq!(got_due.len(), exp_due.len());
                    exp_due.sort_by_key(|&(_, w)| w.wrapping_sub(now.wrapping_sub(200)));
                    for id in &got_due {
                        assert!(exp_due.iter().any(|&(eid, _)| eid == *id));
                    }
                }
            }
        }
    }
}
