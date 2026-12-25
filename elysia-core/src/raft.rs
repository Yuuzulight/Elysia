//! Fixed membership. Persist checkpoint before delivering any outbound packet.
//! The replicated state machine is an append-only sequence of u64 commands.
use alloc::vec::Vec;
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Role {
    Follower,
    Candidate,
    Leader,
}
pub type Entry = (u64, u64);
#[derive(Clone)]
pub enum Rpc {
    Vote((u64, usize)),
    Granted,
    Append {
        base: usize,
        base_term: u64,
        commit: usize,
        suffix: Vec<Entry>,
    },
    InstallSnapshot {
        index: usize,
        last_term: u64,
        offset: usize,
        data: Vec<u8>,
        done: bool,
    },
    Progress {
        index: usize,
        offset: usize,
    },
    Ack(usize),
}
#[derive(Clone)]
pub struct Packet {
    pub from: usize,
    pub to: usize,
    pub term: u64,
    pub rpc: Rpc,
}
pub const CHUNK: usize = 1024;
#[cfg(feature = "std")]
mod disk;
#[cfg(feature = "std")]
pub use disk::Durable;
#[derive(Clone, Default)]
struct Transfer {
    index: usize,
    term: u64,
    bytes: Vec<u8>,
}
#[derive(Clone)]
pub struct Node {
    id: usize,
    n: usize,
    term: u64,
    vote: Option<usize>,
    role: Role,
    elapsed: u64,
    // Decoded state machine followed by speculative commands.
    history: Vec<Entry>,
    snapshot: Transfer,
    incoming: Transfer,
    offsets: Vec<usize>,
    commit: usize,
    matched: Vec<usize>,
}
impl Node {
    pub fn new(id: usize, n: usize) -> Self {
        assert!((3..=5).contains(&n) && id < n);
        Self {
            id,
            n,
            term: 0,
            vote: None,
            role: Role::Follower,
            elapsed: 0,
            history: vec![],
            snapshot: Transfer::default(),
            incoming: Transfer::default(),
            offsets: vec![0; n],
            commit: 0,
            matched: vec![0; n],
        }
    }
    pub fn role(&self) -> Role {
        self.role
    }
    pub fn term(&self) -> u64 {
        self.term
    }
    pub fn committed(&self) -> &[Entry] {
        &self.history[..self.commit]
    }
    pub fn propose(&mut self, value: u64) -> Option<usize> {
        if self.role != Role::Leader {
            return None;
        }
        self.history.push((self.term, value));
        self.matched[self.id] = self.history.len();
        Some(self.history.len())
    }
    fn last(&self) -> (u64, usize) {
        (self.history.last().map_or(0, |e| e.0), self.history.len())
    }
    fn packet(&self, to: usize, rpc: Rpc) -> Packet {
        Packet {
            from: self.id,
            to,
            term: self.term,
            rpc,
        }
    }
    fn broadcast(&self, rpc: Rpc) -> Vec<Packet> {
        (0..self.n)
            .filter(|&i| i != self.id)
            .map(|i| self.packet(i, rpc.clone()))
            .collect()
    }
    fn heartbeat(&self) -> Vec<Packet> {
        let s = &self.snapshot;
        (0..self.n)
            .filter(|&i| i != self.id)
            .map(|i| {
                let rpc = if self.matched[i] < s.index {
                    let offset = self.offsets[i];
                    let end = (offset + CHUNK).min(s.bytes.len());
                    Rpc::InstallSnapshot {
                        index: s.index,
                        last_term: s.term,
                        offset,
                        data: s.bytes[offset..end].to_vec(),
                        done: end == s.bytes.len(),
                    }
                } else {
                    Rpc::Append {
                        base: s.index,
                        base_term: s.term,
                        commit: self.commit,
                        suffix: self.log().to_vec(),
                    }
                };
                self.packet(i, rpc)
            })
            .collect()
    }
    pub fn history(&self) -> &[Entry] {
        &self.history
    }
    pub fn log(&self) -> &[Entry] {
        &self.history[self.snapshot.index..]
    }
    pub fn snapshot(&self) -> (usize, u64, &[u8]) {
        (
            self.snapshot.index,
            self.snapshot.term,
            &self.snapshot.bytes,
        )
    }
    pub fn voted_for(&self) -> Option<usize> {
        self.vote
    }
    pub fn compact(&mut self) {
        if self.commit <= self.snapshot.index {
            return;
        }
        self.snapshot = Transfer {
            index: self.commit,
            term: self.history[self.commit - 1].0,
            bytes: self
                .committed()
                .iter()
                .flat_map(|&(t, v)| [t, v])
                .flat_map(u64::to_le_bytes)
                .collect(),
        };
        self.offsets.fill(0);
    }
    pub fn tick(&mut self) -> Vec<Packet> {
        if self.role == Role::Leader {
            return self.heartbeat();
        }
        self.elapsed += 1;
        if self.elapsed < 6 + 3 * ((self.id as u64 + self.term) % self.n as u64) {
            return vec![];
        }
        self.term += 1;
        self.incoming = Transfer::default();
        self.elapsed = 0;
        self.vote = Some(self.id);
        self.role = Role::Candidate;
        self.matched.fill(0);
        self.matched[self.id] = 1;
        self.broadcast(Rpc::Vote(self.last()))
    }
    pub fn receive(&mut self, p: Packet) -> Vec<Packet> {
        assert_eq!(p.to, self.id);
        let i = p.from;
        if p.term < self.term {
            return vec![self.packet(i, Rpc::Ack(0))];
        }
        if p.term > self.term {
            self.incoming = Transfer::default();
            self.term = p.term;
            self.vote = None;
            self.role = Role::Follower;
        }
        match p.rpc {
            Rpc::Vote(last) if last >= self.last() && self.vote.is_none_or(|v| v == i) => {
                self.vote = Some(i);
                self.elapsed = 0;
                return vec![self.packet(i, Rpc::Granted)];
            }
            Rpc::Granted if self.role == Role::Candidate => {
                self.matched[i] = 1;
                if self.matched.iter().sum::<usize>() > self.n / 2 {
                    self.offsets.fill(0);
                    self.role = Role::Leader;
                    self.matched.fill(0);
                    self.matched[self.id] = self.history.len();
                    return self.heartbeat();
                }
            }
            Rpc::Append {
                base,
                base_term,
                commit,
                suffix,
            } => {
                self.role = Role::Follower;
                self.elapsed = 0;
                if base > self.history.len()
                    || (base > 0 && self.history[base - 1].0 != base_term)
                    || commit < base
                    || commit - base > suffix.len()
                {
                    return vec![];
                }
                let protected = self.commit.saturating_sub(base);
                if protected > suffix.len()
                    || self.history[base..base + protected] != suffix[..protected]
                {
                    return vec![];
                }
                let len = base + suffix.len();
                if !self.history[base..].starts_with(&suffix) {
                    self.history.truncate(base);
                    self.history.extend(suffix)
                }
                self.commit = self.commit.max(commit);
                return vec![self.packet(i, Rpc::Ack(len))];
            }
            Rpc::Progress { index, offset }
                if self.role == Role::Leader
                    && index == self.snapshot.index
                    && offset < self.snapshot.bytes.len()
                    && offset.is_multiple_of(CHUNK) =>
            {
                self.offsets[i] = offset;
            }
            Rpc::InstallSnapshot {
                index,
                last_term,
                offset,
                data,
                done,
            } => {
                let Some(total) = index.checked_mul(16) else {
                    return vec![];
                };
                if index == 0
                    || index < self.incoming.index
                    || last_term == 0
                    || last_term > self.term
                    || offset >= total
                    || !offset.is_multiple_of(CHUNK)
                    || data.len() != CHUNK.min(total - offset)
                    || done != (data.len() == total - offset)
                {
                    return vec![];
                }
                self.role = Role::Follower;
                self.elapsed = 0;
                if index <= self.commit {
                    if self.history[index - 1].0 == last_term {
                        return vec![self.packet(i, Rpc::Ack(index))];
                    }
                    return vec![];
                }
                let t = &mut self.incoming;
                if offset == 0 && (index != t.index || last_term != t.term) {
                    *t = Transfer {
                        index,
                        term: last_term,
                        bytes: vec![],
                    }
                }
                if t.index != index || t.term != last_term || offset != t.bytes.len() {
                    let offset = if t.index == index && t.term == last_term {
                        t.bytes.len()
                    } else {
                        0
                    };
                    return vec![self.packet(i, Rpc::Progress { index, offset })];
                }
                t.bytes.extend(data);
                if !done {
                    let offset = t.bytes.len();
                    return vec![self.packet(i, Rpc::Progress { index, offset })];
                }
                let snapshot = core::mem::take(t);
                let mut prefix = decode(&snapshot.bytes);
                if prefix[index - 1].0 != last_term || !prefix.starts_with(self.committed()) {
                    return vec![];
                }
                if self
                    .history
                    .get(index - 1)
                    .is_some_and(|e| e.0 == last_term)
                {
                    prefix.extend_from_slice(&self.history[index..])
                }
                self.history = prefix;
                self.snapshot = snapshot;
                self.commit = index;
                return vec![self.packet(i, Rpc::Ack(index))];
            }
            Rpc::Ack(index) if self.role == Role::Leader => {
                self.matched[i] = self.matched[i].max(index);
                let mut a = self.matched.clone();
                a.sort_unstable();
                let q = a[(self.n - 1) / 2];
                if q > self.commit && self.history[q - 1].0 == self.term {
                    self.commit = q
                }
            }
            _ => {}
        }
        vec![]
    }
    pub fn checkpoint(&self) -> Vec<u8> {
        let mut b: Vec<_> = [
            self.term,
            self.vote.unwrap_or(self.n) as u64,
            self.commit as u64,
            self.snapshot.index as u64,
            self.snapshot.term,
        ]
        .into_iter()
        .flat_map(u64::to_le_bytes)
        .collect();
        b.extend_from_slice(&self.snapshot.bytes);
        b.extend(
            self.log()
                .iter()
                .flat_map(|&(t, v)| [t, v])
                .flat_map(u64::to_le_bytes),
        );
        b
    }
    pub fn restore(id: usize, n: usize, b: &[u8]) -> Self {
        let mut node = Self::new(id, n);
        node.term = word(b);
        let vote = word(&b[8..]) as usize;
        node.vote = (vote < n).then_some(vote);
        node.commit = word(&b[16..]) as usize;
        let index = word(&b[24..]) as usize;
        node.snapshot = Transfer {
            index,
            term: word(&b[32..]),
            bytes: b[40..40 + 16 * index].to_vec(),
        };
        node.history = decode(&b[40..]);
        node
    }
}
fn word(b: &[u8]) -> u64 {
    u64::from_le_bytes(b[..8].try_into().unwrap())
}
fn decode(b: &[u8]) -> Vec<Entry> {
    b.as_chunks::<16>()
        .0
        .iter()
        .map(|b| (word(b), word(&b[8..])))
        .collect()
}
