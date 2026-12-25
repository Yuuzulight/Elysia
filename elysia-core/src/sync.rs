//! Monotonic physical milliseconds plus a logical counter. Preserve state on restart.
use alloc::{collections::BTreeMap, vec::Vec};
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub struct Clock(pub u64, pub u64);
impl Clock {
    pub fn tick(&mut self, now: u64, remote: Self) {
        let high = (*self).max(remote);
        *self = if now > high.0 {
            Self(now, 0)
        } else {
            Self(high.0, high.1.checked_add(1).expect("clock exhausted"))
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Edit {
    pub clock: Clock,
    pub device: u64,
    pub deleted: bool,
    pub value: u64,
}
pub type Delta = Vec<(u64, Edit)>;
#[derive(Clone, Debug, PartialEq)]
pub struct Digest {
    pub root: u64,
    pub leaves: [u64; 16],
}
fn mix(h: u64, x: u64) -> u64 {
    x.to_le_bytes()
        .iter()
        .fold(h, |a, b| (a ^ *b as u64).wrapping_mul(1099511628211))
}
pub struct Replica {
    id: u64,
    clock: Clock,
    rows: BTreeMap<u64, Edit>,
}
impl Replica {
    pub fn new(id: u64) -> Self {
        Self {
            id,
            clock: Clock::default(),
            rows: BTreeMap::new(),
        }
    }
    pub fn edit(&mut self, now: u64, k: u64, v: Option<u64>) {
        self.clock.tick(now, Clock::default());
        self.rows.insert(
            k,
            Edit {
                clock: self.clock,
                device: self.id,
                deleted: v.is_none(),
                value: v.unwrap_or_default(),
            },
        );
    }
    pub fn get(&self, k: u64) -> Option<u64> {
        self.rows.get(&k).filter(|e| !e.deleted).map(|e| e.value)
    }
    pub fn merge(&mut self, now: u64, delta: Delta) {
        for (k, e) in delta {
            if self.rows.get(&k).is_none_or(|old| *old < e) {
                self.clock.tick(now, e.clock);
                self.rows.insert(k, e);
            }
        }
    }
    pub fn digest(&self) -> Digest {
        let mut leaves = [14695981039346656037; 16];
        for (&k, e) in &self.rows {
            let h = &mut leaves[k as usize % 16];
            *h = [k, e.clock.0, e.clock.1, e.device, e.deleted as u64, e.value]
                .into_iter()
                .fold(*h, mix)
        }
        Digest {
            root: leaves.into_iter().fold(14695981039346656037, mix),
            leaves,
        }
    }
    pub fn delta(&self, peer: &Digest) -> Delta {
        let d = self.digest();
        self.rows
            .iter()
            .filter_map(|(&k, &e)| {
                let i = k as usize % 16;
                (d.leaves[i] != peer.leaves[i]).then_some((k, e))
            })
            .collect()
    }
    pub fn rows(&self) -> &BTreeMap<u64, Edit> {
        &self.rows
    }
}
