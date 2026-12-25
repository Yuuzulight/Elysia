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
        snapshot: Vec<Entry>,
        suffix: Vec<Entry>,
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
pub struct Node {
    id: usize,
    n: usize,
    term: u64,
    vote: Option<usize>,
    role: Role,
    elapsed: u64,
    log: Vec<Entry>,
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
            log: vec![],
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
        &self.log[..self.commit]
    }
    pub fn propose(&mut self, value: u64) -> Option<usize> {
        if self.role != Role::Leader {
            return None;
        }
        self.log.push((self.term, value));
        self.matched[self.id] = self.log.len();
        Some(self.log.len())
    }
    fn last(&self) -> (u64, usize) {
        (self.log.last().map_or(0, |e| e.0), self.log.len())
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
        self.broadcast(Rpc::Append {
            snapshot: self.committed().to_vec(),
            suffix: self.log[self.commit..].to_vec(),
        })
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
                    self.role = Role::Leader;
                    self.matched.fill(0);
                    self.matched[self.id] = self.log.len();
                    return self.heartbeat();
                }
            }
            Rpc::Append {
                mut snapshot,
                suffix,
            } => {
                self.role = Role::Follower;
                self.elapsed = 0;
                let commit = snapshot.len();
                snapshot.extend(suffix);
                // Delayed heartbeats cannot roll back a longer matching prefix.
                if !snapshot.starts_with(self.committed()) {
                    return vec![];
                }
                let len = snapshot.len();
                if !self.log.starts_with(&snapshot) {
                    self.log = snapshot
                }
                self.commit = self.commit.max(commit);
                return vec![self.packet(i, Rpc::Ack(len))];
            }
            Rpc::Ack(index) if self.role == Role::Leader => {
                self.matched[i] = self.matched[i].max(index);
                let mut a = self.matched.clone();
                a.sort_unstable();
                let q = a[(self.n - 1) / 2];
                if q > self.commit && self.log[q - 1].0 == self.term {
                    self.commit = q
                }
            }
            _ => {}
        }
        vec![]
    }
    pub fn checkpoint(&self) -> Vec<u8> {
        [
            self.term,
            self.vote.unwrap_or(self.n) as u64,
            self.commit as u64,
        ]
        .into_iter()
        .chain(self.log.iter().flat_map(|&(t, v)| [t, v]))
        .flat_map(u64::to_le_bytes)
        .collect()
    }
    /// Trusted, checksum-verified checkpoint for the same node and membership.
    pub fn restore(id: usize, n: usize, b: &[u8]) -> Self {
        let mut node = Self::new(id, n);
        let mut it = b
            .chunks(8)
            .map(|x| u64::from_le_bytes(x.try_into().unwrap()));
        node.term = it.next().unwrap();
        let v = it.next().unwrap() as usize;
        node.vote = (v < n).then_some(v);
        node.commit = it.next().unwrap() as usize;
        while let Some(t) = it.next() {
            node.log.push((t, it.next().unwrap()))
        }
        node
    }
}
